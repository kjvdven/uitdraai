use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::render::Rendered;

const WEASYPRINT_MISSING: &str = "weasyprint not found, needed for PDF export.
Install it with your package manager:
  Arch:          sudo pacman -S python-weasyprint
  Fedora:        sudo dnf install weasyprint
  Debian/Ubuntu: sudo apt install weasyprint
  NixOS:         add `weasyprint` to your packages";

/// Writes `html` to `output` as PDF with WeasyPrint.
///
/// Relative links and images resolve against `base_dir`, the Markdown file's directory.
/// Remote URLs are only fetched with `allow_remote`, matching the page's CSP.
pub fn export_pdf(html: &str, base_dir: &Path, output: &Path, allow_remote: bool) -> Result<()> {
    // Trailing slash, or the last path segment is treated as a file and dropped.
    let mut base_url = OsString::from(base_dir);
    base_url.push("/");

    let protocols = if allow_remote {
        "file,data,https"
    } else {
        "file,data"
    };

    let mut child = Command::new("weasyprint")
        .arg("--base-url")
        .arg(&base_url)
        .arg("--allowed-protocols")
        .arg(protocols)
        .arg("--")
        .arg("-")
        .arg(output)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| match err.kind() {
            ErrorKind::NotFound => anyhow!(WEASYPRINT_MISSING),
            _ => anyhow!(err).context("cannot start weasyprint"),
        })?;

    let mut stdin = child.stdin.take().context("weasyprint has no stdin")?;
    // Write from a thread so a chatty stderr can't deadlock against a full stdin pipe.
    let (written, finished) = std::thread::scope(|scope| {
        let writer = scope.spawn(move || stdin.write_all(html.as_bytes()));
        let finished = child.wait_with_output();
        (writer.join(), finished)
    });
    let finished = finished.context("weasyprint did not finish")?;
    if !finished.status.success() {
        bail!(
            "weasyprint failed ({}):\n{}",
            finished.status,
            String::from_utf8_lossy(&finished.stderr).trim_end()
        );
    }
    written
        .map_err(|_| anyhow!("writing HTML to weasyprint panicked"))?
        .context("cannot send HTML to weasyprint")
}

/// Everything an EPUB holds.
pub struct Book<'a> {
    pub title: &'a str,
    pub author: &'a str,
    pub css: &'a str,
    pub rendered: &'a Rendered,
    pub images: &'a [BookImage],
}

/// A local image to bundle: the file on disk and its path inside the book.
#[derive(Debug, PartialEq, Eq)]
pub struct BookImage {
    pub source: PathBuf,
    pub path: String,
    pub media_type: &'static str,
    /// Lives outside the Markdown file's folder, so it goes under `images/` with a new URL.
    pub moved: bool,
}

/// Sorts image URLs into images to bundle and skipped ones, each with the reason.
pub fn book_images(urls: &[String], base_dir: &Path) -> (Vec<BookImage>, Vec<String>) {
    let mut images: Vec<BookImage> = Vec::new();
    let mut skipped = Vec::new();
    for url in urls {
        if url.starts_with("data:") {
            continue;
        }
        if url.contains("://") {
            skipped.push(format!("{url}: remote images are not bundled"));
            continue;
        }
        let decoded = percent_decode(url);
        let source = base_dir.join(&decoded);
        if images.iter().any(|image| image.source == source) {
            continue;
        }
        let media_type = match image_media_type(&decoded) {
            Ok(media_type) => media_type,
            Err(reason) => {
                skipped.push(format!("{url}: {reason}"));
                continue;
            }
        };
        if !source.is_file() {
            skipped.push(format!("{url}: file not found"));
            continue;
        }
        let moved = !Path::new(&decoded)
            .components()
            .all(|part| matches!(part, Component::Normal(_)));
        let path = match source.file_name() {
            // The index keeps two outside images with the same name apart.
            Some(name) if moved => format!("images/{}-{}", images.len(), name.to_string_lossy()),
            _ => decoded,
        };
        images.push(BookImage {
            source,
            path,
            media_type,
            moved,
        });
    }
    (images, skipped)
}

/// The new URL of an image that [`book_images`] moved into `images/`.
pub fn moved_image_url(images: &[BookImage], base_dir: &Path, url: &str) -> Option<String> {
    let source = base_dir.join(percent_decode(url));
    images
        .iter()
        .find(|image| image.moved && image.source == source)
        .map(|image| image.path.clone())
}

const CONTAINER_XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
<rootfiles>
<rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
</rootfiles>
</container>
"#;

/// Writes `book` to `output` as an EPUB 3 with a single content document.
pub fn export_epub(book: &Book, output: &Path) -> Result<()> {
    let svg = if book.rendered.html.contains("<svg") {
        r#" properties="svg""#
    } else {
        ""
    };
    let mut manifest = format!(
        r#"<item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
<item id="style" href="style.css" media-type="text/css"/>
<item id="content" href="content.xhtml" media-type="application/xhtml+xml"{svg}/>
"#
    );
    for (i, image) in book.images.iter().enumerate() {
        manifest.push_str(&format!(
            "<item id=\"image-{i}\" href=\"{}\" media-type=\"{}\"/>\n",
            xml_escape(&href_encode(&image.path)),
            image.media_type
        ));
    }

    let title = xml_escape(book.title);
    let creator = match book.author {
        "" => String::new(),
        author => format!("<dc:creator>{}</dc:creator>\n", xml_escape(author)),
    };
    let mut hasher = std::hash::DefaultHasher::new();
    std::hash::Hash::hash(output, &mut hasher);
    let id = std::hash::Hasher::finish(&hasher);
    let modified = utc_timestamp(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs())
            .unwrap_or_default(),
    );
    let opf = format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
<metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
<dc:identifier id="id">urn:uitdraai:{id:016x}</dc:identifier>
<dc:title>{title}</dc:title>
{creator}<dc:language>und</dc:language>
<meta property="dcterms:modified">{modified}</meta>
</metadata>
<manifest>
{manifest}</manifest>
<spine>
<itemref idref="content"/>
</spine>
</package>
"#
    );

    let mut toc = String::new();
    for heading in &book.rendered.headings {
        toc.push_str(&format!(
            "<li><a href=\"content.xhtml#{}\">{}</a></li>\n",
            xml_escape(&heading.id),
            xml_escape(&heading.text)
        ));
    }
    if toc.is_empty() {
        toc = format!("<li><a href=\"content.xhtml\">{title}</a></li>\n");
    }
    let nav = format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<head>
<meta charset="utf-8"/>
<title>{title}</title>
</head>
<body>
<nav epub:type="toc">
<ol>
{toc}</ol>
</nav>
</body>
</html>
"#
    );
    let content = format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
<meta charset="utf-8"/>
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src * data:; style-src 'self' 'unsafe-inline'"/>
<title>{title}</title>
<link rel="stylesheet" href="style.css"/>
</head>
<body>
<main id="content">
{}</main>
</body>
</html>
"#,
        xhtml_attributes(&book.rendered.html)
    );

    let file =
        File::create(output).with_context(|| format!("cannot create {}", output.display()))?;
    let mut zip = ZipWriter::new(file);
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    // Readers detect an EPUB by an uncompressed `mimetype` as the very first entry.
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let entries = [
        ("mimetype", "application/epub+zip", stored),
        ("META-INF/container.xml", CONTAINER_XML, deflated),
        ("OEBPS/content.opf", &opf, deflated),
        ("OEBPS/nav.xhtml", &nav, deflated),
        ("OEBPS/style.css", book.css, deflated),
        ("OEBPS/content.xhtml", &content, deflated),
    ];
    for (name, text, options) in entries {
        zip.start_file(name, options)
            .and_then(|()| Ok(zip.write_all(text.as_bytes())?))
            .with_context(|| format!("cannot write {name} to {}", output.display()))?;
    }
    for image in book.images {
        let mut file = File::open(&image.source)
            .with_context(|| format!("cannot read {}", image.source.display()))?;
        zip.start_file(format!("OEBPS/{}", image.path), deflated)
            .and_then(|()| Ok(io::copy(&mut file, &mut zip)?))
            .with_context(|| format!("cannot write {} to {}", image.path, output.display()))?;
    }
    zip.finish()
        .with_context(|| format!("cannot finish {}", output.display()))?;
    Ok(())
}

/// The document's first heading, or else the file name without extension.
pub fn default_title(rendered: &Rendered, file: &Path) -> String {
    match rendered.headings.first() {
        Some(heading) => heading.text.clone(),
        None => file
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default(),
    }
}

/// The current user's full name from `/etc/passwd`, or else their login name.
pub fn default_author() -> String {
    let user = std::env::var("USER").unwrap_or_default();
    let full_name = fs::read_to_string("/etc/passwd").ok().and_then(|passwd| {
        passwd.lines().find_map(|line| {
            let fields: Vec<&str> = line.split(':').collect();
            // The comment field holds "Full Name,room,phone,…".
            (fields.first() == Some(&user.as_str()))
                .then(|| fields.get(4)?.split(',').next().map(str::trim))
                .flatten()
                .map(str::to_owned)
        })
    });
    match full_name {
        Some(name) if !name.is_empty() => name,
        _ => user,
    }
}

/// The EPUB media type of an image file, or why it can't be bundled.
fn image_media_type(path: &str) -> Result<&'static str, &'static str> {
    let extension = Path::new(path)
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase());
    match extension.as_deref() {
        Some("png") => Ok("image/png"),
        Some("jpg" | "jpeg") => Ok("image/jpeg"),
        Some("gif") => Ok("image/gif"),
        Some("svg") => Ok("image/svg+xml"),
        Some("webp") => Ok("image/webp"),
        _ => Err("not an EPUB image type (png, jpeg, gif, svg, webp)"),
    }
}

/// Gives comrak's valueless footnote attributes a value, which XHTML requires.
///
/// Matched with their surrounding quotes, which comrak always escapes in text.
fn xhtml_attributes(html: &str) -> String {
    html.replace(
        "class=\"footnotes\" data-footnotes>",
        "class=\"footnotes\" data-footnotes=\"\">",
    )
    .replace("\" data-footnote-ref>", "\" data-footnote-ref=\"\">")
    .replace(
        "class=\"footnote-backref\" data-footnote-backref ",
        "class=\"footnote-backref\" data-footnote-backref=\"\" ",
    )
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Decodes `%20` and friends, so the URL becomes the file's path on disk.
fn percent_decode(url: &str) -> String {
    let bytes = url.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(byte)) => {
                decoded.push(byte);
                i += 3;
            }
            (byte, _) => {
                decoded.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// Encodes a path for the manifest, which needs a valid URL.
fn href_encode(path: &str) -> String {
    let mut href = String::new();
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            href.push(byte as char);
        } else {
            href.push_str(&format!("%{byte:02X}"));
        }
    }
    href
}

/// Formats seconds since the Unix epoch as an ISO 8601 UTC timestamp.
fn utc_timestamp(secs: u64) -> String {
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    // Howard Hinnant's civil_from_days: https://howardhinnant.github.io/date_algorithms.html
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_are_utc_iso_8601() {
        assert_eq!(utc_timestamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc_timestamp(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(utc_timestamp(1_796_576_347), "2026-12-06T16:59:07Z");
    }

    #[test]
    fn only_epub_image_types_are_bundled() {
        assert_eq!(image_media_type("img/a.PNG"), Ok("image/png"));
        assert_eq!(image_media_type("a.svg"), Ok("image/svg+xml"));
        assert!(image_media_type("a.bmp").is_err());
    }

    #[test]
    fn outside_images_move_under_images_and_get_a_new_url() {
        let dir = std::env::temp_dir().join(format!("uitdraai-book-{}", std::process::id()));
        let docs = dir.join("docs");
        fs::create_dir_all(docs.join("img")).unwrap();
        fs::write(docs.join("img/in.png"), "").unwrap();
        fs::write(dir.join("out.png"), "").unwrap();
        let urls = [
            "img/in.png",
            "../out.png",
            "../out.png",
            "gone.png",
            "a.bmp",
        ]
        .map(str::to_owned);

        let (images, skipped) = book_images(&urls, &docs);
        let paths: Vec<(&str, bool)> = images
            .iter()
            .map(|image| (image.path.as_str(), image.moved))
            .collect();
        assert_eq!(paths, [("img/in.png", false), ("images/1-out.png", true)]);
        assert_eq!(skipped.len(), 2);
        assert_eq!(
            moved_image_url(&images, &docs, "../out.png").as_deref(),
            Some("images/1-out.png")
        );
        assert_eq!(moved_image_url(&images, &docs, "img/in.png"), None);
    }

    #[test]
    fn paths_round_trip_through_percent_encoding() {
        assert_eq!(percent_decode("img/a%20b.png"), "img/a b.png");
        assert_eq!(percent_decode("100%.png"), "100%.png");
        assert_eq!(href_encode("img/a b&é.png"), "img/a%20b%26%C3%A9.png");
    }
}
