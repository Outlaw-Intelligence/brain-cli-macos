use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn batch_cites_literal_unicode_matches_and_abstains_on_a_miss() {
    let terms = [
        "日本語",
        "国际化",
        "café",
        "naïve",
        "résumé",
        "Αθήνα",
        "Привет",
        "العربية",
    ];
    let parent = std::env::current_dir().unwrap().join("target");
    fs::create_dir_all(&parent).unwrap();
    let root = parent.join(format!(
        "literal-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    for (i, term) in terms.iter().enumerate() {
        let body = format!("# Sample\n{}Example: {term}\n", "\n".repeat(i + 1));
        fs::write(root.join(format!("sample-{i}.md")), body).unwrap();
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_brain"))
        .env_remove("OBSIDIAN_VAULT_PATH")
        .arg("--vault")
        .arg(&root)
        .args(["--json", "find-batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    writeln!(input, "{}\nzzmissingword", terms.join("\n")).unwrap();
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let data = String::from_utf8(output.stdout).unwrap();
    let rows: Vec<serde_json::Value> = data
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(rows.len(), terms.len() + 1);
    for (i, term) in terms.iter().enumerate() {
        let hit = &rows[i]["results"][0];
        assert_eq!(hit["path"], format!("sample-{i}.md"), "{term}");
        assert_eq!(hit["line"], i + 3, "{term}");
    }
    let miss = &rows[terms.len()];
    assert_eq!(miss["count"], 0);
    assert_eq!(miss["results"], serde_json::json!([]));
}
