//! Publishes the report pages to a branch of any git repo, such as `gh-pages` for GitHub Pages.
//! Where they go is set in `publish.txt`, which is ignored by git, so each person points it at
//! their own repo. Each publish replaces the branch with a single commit, so old reports don't
//! pile up in its history.

use crate::files::in_mod;
use crate::pdx::{Failure, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The settings file, in the tool's folder.
const SETTINGS: &str = "publish.txt";
/// The pages published when the settings name none.
const DEFAULT_PAGES: [&str; 2] = [
    "target/overperformance.html",
    "target/overperformance-forecasting.html",
];

/// Where to publish and what.
#[derive(Debug, PartialEq)]
struct Settings {
    repo: String,
    branch: String,
    title: String,
    pages: Vec<String>,
}

/// Reads `key = value` lines, skipping blank lines and `#` comments. `page` can be given more
/// than once.
fn parse(text: &str) -> Result<Settings> {
    let mut settings = Settings {
        repo: String::new(),
        branch: "gh-pages".to_string(),
        title: "AI test reports".to_string(),
        pages: Vec::new(),
    };
    for (number, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(Failure(format!(
                "{SETTINGS} line {}: expected key = value",
                number + 1
            )));
        };
        let value = value.trim().trim_matches('"').to_string();
        match key.trim() {
            "repo" => settings.repo = value,
            "branch" => settings.branch = value,
            "title" => settings.title = value,
            "page" => settings.pages.push(value),
            other => {
                return Err(Failure(format!(
                    "{SETTINGS} line {}: unknown setting {other}",
                    number + 1
                )))
            }
        }
    }
    if settings.repo.is_empty() {
        return Err(Failure(format!("{SETTINGS} needs a repo = line")));
    }
    if settings.pages.is_empty() {
        settings.pages = DEFAULT_PAGES.map(String::from).to_vec();
    }
    Ok(settings)
}

/// The page's own `<title>`, or its file name.
fn page_title(html: &str, file: &str) -> String {
    html.split_once("<title>")
        .and_then(|(_, rest)| rest.split_once("</title>"))
        .map(|(title, _)| title.trim().to_string())
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| file.to_string())
}

/// Escapes text for HTML.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// A page linking each published page, with when it was written.
fn index(title: &str, pages: &[(String, String, String)]) -> String {
    let links: String = pages
        .iter()
        .map(|(file, name, written)| {
            format!(
                "<li><a href=\"{}\">{}</a> <span>{}</span></li>\n",
                escape(file),
                escape(name),
                escape(written)
            )
        })
        .collect();
    format!(
        "<!DOCTYPE html>
<html lang=\"en\">
<head>
<meta charset=\"utf-8\">
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">
<title>{title}</title>
<style>
:root {{ color-scheme: light dark; }}
body {{ font: 15px/1.5 system-ui, sans-serif; max-width: 40em; margin: 3em auto; padding: 0 1em; }}
li {{ margin: 0.4em 0; }}
span {{ opacity: 0.6; font-size: 13px; margin-left: 0.5em; }}
</style>
</head>
<body>
<h1>{title}</h1>
<ul>
{links}</ul>
</body>
</html>
",
        title = escape(title)
    )
}

/// The GitHub Pages address for a GitHub repo, if it is one.
fn pages_address(repo: &str) -> Option<String> {
    let path = repo
        .strip_prefix("https://github.com/")
        .or_else(|| repo.strip_prefix("git@github.com:"))?;
    let (owner, name) = path.trim_end_matches(".git").split_once('/')?;
    Some(
        if name.eq_ignore_ascii_case(&format!("{owner}.github.io")) {
            format!("https://{owner}.github.io/")
        } else {
            format!("https://{}.github.io/{name}/", owner.to_lowercase())
        },
    )
}

/// Runs git in `folder`, failing with its message if it fails.
fn git(folder: &Path, args: &[&str]) -> Result<()> {
    let status = Command::new("git")
        .args(args)
        .current_dir(folder)
        .status()
        .map_err(|e| Failure(format!("Couldn't run git: {e}")))?;
    if status.success() {
        Ok(())
    } else {
        Err(Failure(format!("git {} failed", args.join(" "))))
    }
}

/// Copies the pages into a fresh folder with an index, commits them and, unless `push` is
/// false, force pushes that one commit to the branch named in `publish.txt`.
pub fn publish(push: bool) -> Result<PathBuf> {
    let tool = in_mod(&["scripts", "hoi4-ai-lab"]);
    let file = tool.join(SETTINGS);
    let text = fs::read_to_string(&file).map_err(|_| {
        Failure(format!(
            "No {}. Copy publish.example.txt to {SETTINGS} in the same folder and set repo to the repo the pages should go to.",
            file.display()
        ))
    })?;
    let settings = parse(&text)?;
    let folder = tool.join("target").join("publish");
    if folder.exists() {
        fs::remove_dir_all(&folder)?;
    }
    fs::create_dir_all(&folder)?;
    let mut listed = Vec::new();
    for page in &settings.pages {
        let source = tool.join(page);
        let html = fs::read_to_string(&source).map_err(|_| {
            Failure(format!(
                "{} doesn't exist yet. Run validate-scores with --charts and --forecasting first.",
                source.display()
            ))
        })?;
        let name = source
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| Failure(format!("{} has no file name", source.display())))?
            .to_string();
        let written = fs::metadata(&source)?
            .modified()
            .map(|t| {
                chrono::DateTime::<chrono::Local>::from(t)
                    .format("written %Y-%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_default();
        fs::write(folder.join(&name), &html)?;
        listed.push((name.clone(), page_title(&html, &name), written));
    }
    fs::write(folder.join("index.html"), index(&settings.title, &listed))?;
    fs::write(folder.join(".nojekyll"), "")?;
    git(&folder, &["init", "-q", "-b", &settings.branch])?;
    git(&folder, &["add", "-A"])?;
    git(&folder, &["commit", "-q", "-m", "Publish report pages"])?;
    if push {
        let refspec = format!("HEAD:refs/heads/{}", settings.branch);
        git(&folder, &["push", "--force", &settings.repo, &refspec])?;
        println!(
            "Published {} pages to the {} branch of {}",
            listed.len(),
            settings.branch,
            settings.repo
        );
        if let Some(address) = pages_address(&settings.repo) {
            println!("They will be at {address} once GitHub Pages serves that branch (Settings, Pages, Deploy from a branch).");
        }
    } else {
        println!("Pages ready in {}, not pushed", folder.display());
    }
    Ok(folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_settings_with_defaults() {
        let s = parse("# where to\nrepo = \"https://github.com/a/b.git\"\n\n").unwrap();
        assert_eq!(s.branch, "gh-pages");
        assert_eq!(s.pages, DEFAULT_PAGES.map(String::from).to_vec());
        let s = parse("repo = x\nbranch = site\npage = one.html\npage = two.html").unwrap();
        assert_eq!((s.branch.as_str(), s.pages.len()), ("site", 2));
        assert!(parse("branch = x").is_err());
        assert!(parse("repo = x\ncolour = red").is_err());
    }

    #[test]
    fn works_out_the_pages_address() {
        assert_eq!(
            pages_address("https://github.com/Mechan0/hoi4-ai-lab.git").as_deref(),
            Some("https://mechan0.github.io/hoi4-ai-lab/")
        );
        assert_eq!(
            pages_address("git@github.com:me/me.github.io.git").as_deref(),
            Some("https://me.github.io/")
        );
        assert_eq!(pages_address("https://gitlab.com/a/b.git"), None);
    }

    #[test]
    fn titles_and_escapes() {
        assert_eq!(
            page_title("<title> Overperformance </title>", "f.html"),
            "Overperformance"
        );
        assert_eq!(page_title("<p>none</p>", "f.html"), "f.html");
        assert!(index("A & B", &[]).contains("A &amp; B"));
    }
}
