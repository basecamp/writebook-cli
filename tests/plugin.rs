#![cfg(test)]

#[test]
fn plugin_version_matches_the_cli() {
    let manifest = include_str!("../skills/.claude-plugin/plugin.json");
    let plugin: serde_json::Value = serde_json::from_str(manifest).unwrap();
    assert_eq!(plugin["version"], env!("CARGO_PKG_VERSION"));
}
