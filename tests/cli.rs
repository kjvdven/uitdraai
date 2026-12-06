use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("uitdraai-cli-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Runs the binary with an empty config dir, so the user's own themes don't leak in.
fn uitdraai(config: &PathBuf, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_uitdraai"))
        .env("XDG_CONFIG_HOME", config)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn render_writes_page_to_stdout_without_scripts() {
    let dir = temp_dir("render");
    let md = dir.join("notes.md");
    fs::write(&md, "# Hi\n\n<script>alert(1)</script>").unwrap();

    let out = uitdraai(&dir, &["render", md.to_str().unwrap()]);
    let html = String::from_utf8(out.stdout).unwrap();
    assert!(out.status.success());
    assert!(html.contains("<h1 id=\"hi\">"));
    assert!(!html.contains("<script>"));
}

#[test]
fn render_turns_math_into_svg() {
    let dir = temp_dir("math");
    let out = uitdraai(&dir, &["render", "tests/fixtures/math.md"]);
    let html = String::from_utf8(out.stdout).unwrap();
    assert!(out.status.success());
    assert_eq!(
        html.matches("<span class=\"math math-inline\"><svg ")
            .count(),
        2
    );
    assert_eq!(
        html.matches("<span class=\"math math-display\"><svg ")
            .count(),
        1
    );
    assert!(html.contains("<span data-math-style=\"inline\">\\frac{1}</span>"));
    assert!(html.contains("costs $5 and $10"));
}

#[test]
fn render_turns_chordpro_into_a_song() {
    let dir = temp_dir("chords");
    let out = uitdraai(&dir, &["render", "tests/fixtures/chords.md"]);
    let html = String::from_utf8(out.stdout).unwrap();
    assert!(out.status.success());
    assert_eq!(html.matches("<article class=\"song\">").count(), 1);
    assert!(html.contains("<span class=\"chord\">G7</span>"));
    assert!(html.contains("font-size: 20pt;"));
    assert!(html.contains("[G]Not a song"));
}

#[test]
fn render_turns_mermaid_into_svg() {
    let dir = temp_dir("mermaid");
    let out = uitdraai(&dir, &["render", "tests/fixtures/mermaid.md"]);
    let html = String::from_utf8(out.stdout).unwrap();
    assert!(out.status.success());
    assert_eq!(html.matches("<div class=\"mermaid\"><svg ").count(), 2);
    assert!(html.contains("class=\"bezel bezel-sequence\""));
    assert_eq!(html.matches("class=\"mermaid mermaid-failed\"").count(), 1);
    assert!(html.contains("A --&gt;"));
}

#[test]
fn render_kitchen_sink() {
    let dir = temp_dir("kitchen-sink");
    let out = uitdraai(&dir, &["render", "tests/fixtures/kitchen-sink.md"]);
    let html = String::from_utf8(out.stdout).unwrap();
    assert!(out.status.success());
    assert!(html.contains("<h6 id=\"heading-6\">"));
    assert!(html.contains("<span class=\"math math-display\"><svg "));
    assert!(html.contains("<img src=\"../../data/screenshot.png\""));
    assert!(!html.contains("<kbd>"));
    assert!(html.contains("<article class=\"song\">"));
}

#[test]
fn render_writes_to_output_file() {
    let dir = temp_dir("output");
    let md = dir.join("notes.md");
    let html = dir.join("notes.html");
    fs::write(&md, "# Hi").unwrap();

    let out = uitdraai(
        &dir,
        &["render", md.to_str().unwrap(), "-o", html.to_str().unwrap()],
    );
    assert!(out.status.success());
    assert!(
        fs::read_to_string(&html)
            .unwrap()
            .contains("<h1 id=\"hi\">")
    );
}

#[test]
fn themes_lists_user_themes_and_dumps_css() {
    let dir = temp_dir("themes");
    let themes = dir.join("uitdraai/themes");
    fs::create_dir_all(&themes).unwrap();
    fs::write(themes.join("zen.css"), "/* zen */").unwrap();

    let list = uitdraai(&dir, &["themes"]);
    assert_eq!(
        String::from_utf8(list.stdout).unwrap(),
        "default\ngithub\nzen\n"
    );

    let dump = uitdraai(&dir, &["themes", "--dump", "zen"]);
    assert_eq!(String::from_utf8(dump.stdout).unwrap(), "/* zen */");
}

#[test]
fn unknown_theme_fails() {
    let dir = temp_dir("unknown");
    let md = dir.join("notes.md");
    fs::write(&md, "# Hi").unwrap();

    let out = uitdraai(&dir, &["render", md.to_str().unwrap(), "--theme", "nope"]);
    assert!(!out.status.success());
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("unknown theme 'nope'")
    );
}

#[test]
fn export_without_weasyprint_explains_how_to_install() {
    let dir = temp_dir("nopdf");
    let md = dir.join("notes.md");
    fs::write(&md, "# Hi").unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_uitdraai"))
        .env("XDG_CONFIG_HOME", &dir)
        .env("PATH", "")
        .args(["export", md.to_str().unwrap(), "--pdf"])
        .output()
        .unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(!out.status.success());
    assert!(stderr.contains("weasyprint not found"));
    assert!(stderr.contains("sudo pacman -S python-weasyprint"));
}

#[test]
fn export_writes_pdf_next_to_markdown() {
    if Command::new("weasyprint")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("skipped: weasyprint not installed");
        return;
    }
    let dir = temp_dir("pdf");
    let md = dir.join("notes.md");
    fs::write(&md, "# Hi\n\n![img](missing.png)").unwrap();

    let out = uitdraai(&dir, &["export", md.to_str().unwrap(), "--pdf"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        fs::read(dir.join("notes.pdf"))
            .unwrap()
            .starts_with(b"%PDF")
    );
}

#[test]
fn timing_logs_each_step_to_stderr() {
    let dir = temp_dir("timing");
    let md = dir.join("notes.md");
    fs::write(&md, "# Hi").unwrap();

    let out = uitdraai(&dir, &["render", md.to_str().unwrap(), "--timing"]);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success());
    for step in ["read", "theme", "render"] {
        assert!(stderr.contains(&format!("timing: {step} ")), "{stderr}");
    }
}

#[test]
fn config_theme_is_used_unless_a_flag_overrides_it() {
    let dir = temp_dir("config-theme");
    let app = dir.join("uitdraai");
    fs::create_dir_all(app.join("themes")).unwrap();
    fs::write(app.join("themes/zen.css"), "/* zen */").unwrap();
    fs::write(app.join("config.toml"), "theme = \"zen\"\n").unwrap();
    let md = dir.join("notes.md");
    fs::write(&md, "# Hi").unwrap();

    let out = uitdraai(&dir, &["render", md.to_str().unwrap()]);
    assert!(String::from_utf8(out.stdout).unwrap().contains("/* zen */"));

    let out = uitdraai(
        &dir,
        &["render", md.to_str().unwrap(), "--theme", "default"],
    );
    assert!(!String::from_utf8(out.stdout).unwrap().contains("/* zen */"));
}

#[test]
fn invalid_config_names_the_bad_key() {
    let dir = temp_dir("config-typo");
    fs::create_dir_all(dir.join("uitdraai")).unwrap();
    fs::write(dir.join("uitdraai/config.toml"), "thme = \"zen\"\n").unwrap();

    let out = uitdraai(&dir, &["themes"]);
    assert!(!out.status.success());
    assert!(String::from_utf8(out.stderr).unwrap().contains("thme"));
}

/// Opens an exported EPUB for reading.
fn read_epub(path: &PathBuf) -> zip::ZipArchive<fs::File> {
    zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap()
}

fn entry_text(epub: &mut zip::ZipArchive<fs::File>, name: &str) -> String {
    let mut text = String::new();
    std::io::Read::read_to_string(&mut epub.by_name(name).unwrap(), &mut text).unwrap();
    text
}

#[test]
fn export_epub_writes_valid_xml_for_kitchen_sink() {
    let dir = temp_dir("epub");
    let out = uitdraai(
        &dir,
        &[
            "export",
            "tests/fixtures/kitchen-sink.md",
            "--epub",
            "--author",
            "A & B",
            "-o",
            dir.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mut epub = read_epub(&dir.join("kitchen-sink.epub"));

    let first = epub.by_index(0).unwrap();
    assert_eq!(first.name().unwrap(), "mimetype");
    assert_eq!(first.compression(), zip::CompressionMethod::Stored);
    drop(first);
    assert_eq!(entry_text(&mut epub, "mimetype"), "application/epub+zip");

    for name in [
        "META-INF/container.xml",
        "OEBPS/content.opf",
        "OEBPS/nav.xhtml",
        "OEBPS/content.xhtml",
    ] {
        let text = entry_text(&mut epub, name);
        // `<!DOCTYPE html>` is valid XHTML but roxmltree rejects DTDs by default.
        let options = roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        };
        if let Err(err) = roxmltree::Document::parse_with_options(&text, options) {
            panic!("{name} is not well-formed XML: {err}");
        }
    }
    let opf = entry_text(&mut epub, "OEBPS/content.opf");
    assert!(opf.contains("<dc:title>Kitchen sink</dc:title>"));
    assert!(opf.contains("<dc:creator>A &amp; B</dc:creator>"));
    let content = entry_text(&mut epub, "OEBPS/content.xhtml");
    assert!(content.contains("content=\"default-src 'none';"));
}

#[test]
fn export_epub_bundles_local_images_and_reports_the_rest() {
    let root = temp_dir("epub-images");
    let dir = root.join("docs");
    fs::create_dir_all(dir.join("img")).unwrap();
    fs::write(dir.join("img/a b.png"), b"png").unwrap();
    fs::write(root.join("up.png"), b"up").unwrap();
    let md = dir.join("notes.md");
    fs::write(
        &md,
        "![a](img/a%20b.png) ![gone](missing.png) ![up](../up.png) ![far](https://x.test/r.png)",
    )
    .unwrap();

    let out = uitdraai(
        &dir,
        &["export", md.to_str().unwrap(), "--epub", "--title", "Notes"],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("missing.png: file not found"));
    assert!(!stderr.contains("up.png"));
    assert!(stderr.contains("https://x.test/r.png: remote images are not bundled"));

    let mut epub = read_epub(&dir.join("notes.epub"));
    assert_eq!(entry_text(&mut epub, "OEBPS/img/a b.png"), "png");
    assert_eq!(entry_text(&mut epub, "OEBPS/images/1-up.png"), "up");
    let content = entry_text(&mut epub, "OEBPS/content.xhtml");
    assert!(content.contains("src=\"images/1-up.png\""));
    assert!(content.contains("src=\"img/a%20b.png\""));
    let opf = entry_text(&mut epub, "OEBPS/content.opf");
    assert!(opf.contains("href=\"img/a%20b.png\" media-type=\"image/png\""));
    assert!(opf.contains("<dc:title>Notes</dc:title>"));
}

#[test]
fn export_epub_strips_raw_html_even_when_allowed() {
    let dir = temp_dir("epub-html");
    let md = dir.join("notes.md");
    fs::write(&md, "<b>bold<br></b>").unwrap();

    let out = uitdraai(
        &dir,
        &["export", md.to_str().unwrap(), "--epub", "--allow-html"],
    );
    assert!(out.status.success());
    let content = entry_text(
        &mut read_epub(&dir.join("notes.epub")),
        "OEBPS/content.xhtml",
    );
    assert!(!content.contains("<b>"));
}

#[test]
fn title_needs_epub() {
    let dir = temp_dir("title-pdf");
    let out = uitdraai(
        &dir,
        &["export", "tests/fixtures/math.md", "--pdf", "--title", "x"],
    );
    assert!(!out.status.success());
}
