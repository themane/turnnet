//! One version for every SDK (web plan M38; Decisions PKG-002): the web
//! package and the Kotlin and Android libraries carry the crates' version,
//! with `-SNAPSHOT` until the wire freeze.

fn read(path: &str) -> String {
    std::fs::read_to_string(format!("{}/{path}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

#[test]
fn the_web_package_and_the_app_sdks_have_one_version() {
    let web = read("js/package.json");
    let web = web
        .lines()
        .find_map(|l| l.trim().strip_prefix("\"version\": \""))
        .and_then(|v| v.strip_suffix("\","))
        .expect("a version in package.json");
    let app = read("../../platform/gradle.properties");
    let app = app
        .lines()
        .find_map(|l| l.trim().strip_prefix("turnnetVersion="))
        .expect("turnnetVersion in gradle.properties");
    assert_eq!(web, app);
    assert_eq!(
        web.strip_suffix("-SNAPSHOT").unwrap_or(web),
        env!("CARGO_PKG_VERSION")
    );
}
