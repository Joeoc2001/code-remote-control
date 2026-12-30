use crc_protocol::ManagedContainer;
use crc_ui_tests::app::with_app;
use crc_ui_tests::fixtures::{CREATED_AT, make_container};
use crc_ui_tests::page::{Find, viewport};
use serde_json::json;

fn keeps_the_delete_button_clear_of_the_logs_link(width: u32) {
    let container = ManagedContainer {
        repo_name: "example/a-very-long-repository-name-that-goes-on".into(),
        ..make_container("a", CREATED_AT, "exited")
    };
    with_app([("/api/containers", json!([container]))], async |app| {
        let page = app.open_with(viewport(width, 844), "/").await;
        let card = page.css("article");
        card.text("Container offline").appears().await;
        let logs = card.link("Logs").bounds().await;
        let remove = card.button("Delete container").bounds().await;
        let bounds = card.bounds().await;

        assert!(logs.y + logs.height <= remove.y, "logs {logs:?}, delete {remove:?}");
        assert!(remove.y + remove.height <= bounds.y + bounds.height, "{remove:?} leaves the card {bounds:?}");
        assert!(remove.x + remove.width <= bounds.x + bounds.width, "{remove:?} leaves the card {bounds:?}");
    });
}

#[test]
fn keeps_the_delete_button_clear_of_the_logs_link_at_320px() {
    keeps_the_delete_button_clear_of_the_logs_link(320);
}

#[test]
fn keeps_the_delete_button_clear_of_the_logs_link_at_390px() {
    keeps_the_delete_button_clear_of_the_logs_link(390);
}

#[test]
fn keeps_the_delete_button_clear_of_the_logs_link_at_1280px() {
    keeps_the_delete_button_clear_of_the_logs_link(1280);
}
