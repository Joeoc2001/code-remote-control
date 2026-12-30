use std::future::Future;
use std::sync::LazyLock;
use std::time::Duration;

use playwright_rs::{Browser, Playwright};
use tokio::runtime::Runtime;
use tokio::sync::OnceCell;

const TEST_DEADLINE: Duration = Duration::from_secs(180);

static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| Runtime::new().expect("a tokio runtime"));
static BROWSER: OnceCell<(Playwright, Browser)> = OnceCell::const_new();

pub fn run(test: impl Future<Output = ()>) {
    RUNTIME.block_on(async {
        tokio::time::timeout(TEST_DEADLINE, test).await.expect("the test ran past its deadline");
    });
}

pub async fn browser() -> &'static Browser {
    let (_, browser) = BROWSER.get_or_init(launch).await;
    browser
}

async fn launch() -> (Playwright, Browser) {
    let playwright = Playwright::launch().await.expect("the Playwright driver starts");
    let engine = match std::env::var("CRC_BROWSER").as_deref() {
        Err(std::env::VarError::NotPresent) | Ok("chromium") => playwright.chromium(),
        Ok("webkit") => playwright.webkit(),
        other => panic!("CRC_BROWSER must be chromium or webkit, not {other:?}"),
    };
    let browser = engine.launch().await.unwrap_or_else(|err| panic!("{err}"));
    (playwright, browser)
}
