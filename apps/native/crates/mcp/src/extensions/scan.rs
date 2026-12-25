//! Credential scan of staged source, by the rules publishing follows
//! (pm-services `publish_tree`): credentials never reach the library;
//! extensions declare `vars` instead.
use pm_services::surfaces::publish_tree::{Finding, MAX_FILE_BYTES, keys_in, keys_in_file, scan_file};
use std::{fs, path::Path};

const MAX_ENTRIES: usize = 4000;

/// `scan_file`'s kinds, as an agent reads them.
fn label(kind: &str) -> &'static str {
    match kind {
        "anthropic_key" => "an Anthropic API key",
        "stripe_key" => "a Stripe key",
        "openai_key" => "an OpenAI API key",
        "aws_access_key" => "an AWS access key",
        "github_token" => "a GitHub token",
        "gitlab_token" => "a GitLab token",
        "slack_token" => "a Slack token",
        "google_api_key" => "a Google API key",
        "jwt" => "a JWT",
        "pem_private_key" => "a private key",
        "npm_token" => "an npm token",
        "huggingface_token" => "a Hugging Face token",
        "setting" => "a password",
        _ => "a secret",
    }
}
/// Every blocking credential in an extension folder, as agent-facing lines.
pub fn scan_extension(id: &str, root: &Path) -> std::io::Result<Vec<String>> {
    fn walk(
        dir: &Path,
        prefix: &str,
        seen: &mut usize,
        out: &mut Vec<Finding>,
    ) -> std::io::Result<()> {
        let mut entries = fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "node_modules" || name == ".git" {
                continue;
            }
            *seen += 1;
            if *seen > MAX_ENTRIES {
                return Err(std::io::Error::other(format!(
                    "{} has more than {MAX_ENTRIES} files; nothing was published.",
                    dir.display()
                )));
            }
            let relative = format!("{prefix}{name}");
            let meta = fs::symlink_metadata(entry.path())?;
            if meta.is_dir() {
                walk(&entry.path(), &format!("{relative}/"), seen, out)?;
            } else if meta.is_file() && meta.len() <= MAX_FILE_BYTES as u64 {
                out.extend(scan_file(&relative, &fs::read(entry.path())?));
            } else if meta.is_file() {
                // Too large to publish, and to hold: only for keys.
                let mut kinds = keys_in(&relative);
                kinds.extend(keys_in_file(fs::File::open(entry.path())?)?);
                out.extend(kinds.into_iter().map(|kind| Finding {
                    path: relative.clone(),
                    line: 0,
                    kind,
                    waived: None,
                }));
            }
        }
        Ok(())
    }
    let mut found = vec![];
    walk(root, "", &mut 0, &mut found)?;
    Ok(found
        .iter()
        .filter(|f| f.waived.is_none())
        .map(|f| {
            let place = match f.line {
                // A name that is a key itself isn't repeated.
                _ if !keys_in(&f.path).is_empty() => format!("{id}: the name of one of its files"),
                0 => format!("{id}/{}", f.path),
                line => format!("{id}/{}:{line}", f.path),
            };
            format!("{place} looks like {}. Declare it in manifest vars and read api.vars. Nothing was published.", label(f.kind))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::scan_extension;
    #[test]
    fn credentials_block_in_any_file_and_ordinary_source_does_not() {
        let root = tempfile::tempdir().unwrap();
        let scan = |path: &str, data: &[u8]| {
            let path = root.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, data).unwrap();
            let found = scan_extension("glow", root.path()).unwrap();
            std::fs::remove_file(path).unwrap();
            found
        };
        // Built at runtime so no credential-shaped literal sits in the repository.
        let key = format!("sk-{}", "a1B2".repeat(6));
        let line = format!("const k = \"{key}\";");
        let says = |place: &str, what: &str| vec![format!("{place} looks like {what}. Declare it in manifest vars and read api.vars. Nothing was published.")];
        for path in ["index.ts", "src/panel.jsx", "tool.py", ".npmrc", "LICENSE"] {
            assert_eq!(scan(path, line.as_bytes()), says(&format!("glow/{path}:1"), "an OpenAI API key"));
        }
        let picture = [b"\x89PNG\0", line.as_bytes()].concat();
        assert_eq!(scan("logo.png", &picture), says("glow/logo.png", "an OpenAI API key"));
        let large = [vec![b' '; 3 << 20], line.clone().into_bytes()].concat();
        assert_eq!(scan("table.json", &large), says("glow/table.json", "an OpenAI API key"));
        let [named] = &scan(&format!("{key}.txt"), b"x")[..] else { panic!() };
        assert!(!named.contains(&key), "{named}");
        let random = "q7Az9M2bP4xT8nV6kR3wY5cH1jL0sD4fG9uQ";
        assert_eq!(scan("a.ts", format!("t = `{random}`").as_bytes()), says("glow/a.ts:1", "a secret"));
        let waived = format!("t = '{random}' // powermove-secret-ok: public fixture id");
        assert!(scan("a.ts", waived.as_bytes()).is_empty());
        assert!(scan("node_modules/a/index.js", line.as_bytes()).is_empty());
        assert!(scan("a.ts", b"import { view } from './panel';").is_empty());
    }
}
