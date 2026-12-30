#[tokio::main]
async fn main() -> playwright_rs::Result<()> {
    let browsers: Vec<String> = std::env::args().skip(1).collect();
    assert!(!browsers.is_empty(), "name the browsers to install, for example: chromium webkit");
    let browsers: Vec<&str> = browsers.iter().map(String::as_str).collect();
    playwright_rs::install_browsers_with_deps(Some(&browsers)).await
}
