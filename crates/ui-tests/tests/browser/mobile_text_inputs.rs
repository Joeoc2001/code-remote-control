use crc_protocol::{AppEvent, RepoWorkItem, Task, TaskPhase};
use crc_ui_tests::app::{App, with_app};
use crc_ui_tests::fixtures::{CREATED_AT, github_repos, make_container, make_task};
use crc_ui_tests::page::{Find, Page, viewport};
use serde_json::{Value, json};

const PHONE: (u32, u32) = (390, 844);
const DESKTOP: (u32, u32) = (1280, 800);
const REPO_SEARCH: &str = "input[placeholder='Search repositories...']";

const PROSE_HINTS: [(&str, &str); 6] = [
    ("autocorrect", "on"),
    ("autocapitalize", "sentences"),
    ("spellcheck", "true"),
    ("autocomplete", "on"),
    ("inputmode", "text"),
    ("enterkeyhint", "enter"),
];

const SEARCH_HINTS: [(&str, &str); 6] = [
    ("type", "search"),
    ("autocorrect", "off"),
    ("autocapitalize", "none"),
    ("spellcheck", "false"),
    ("autocomplete", "off"),
    ("enterkeyhint", "search"),
];

const COUNT_KEYDOWN_LISTENERS: &str = "
    window.keydownListeners = { added: 0, removed: 0 };
    const { addEventListener, removeEventListener } = document;
    document.addEventListener = function (type, ...rest) {
        if (type === 'keydown') window.keydownListeners.added += 1;
        return addEventListener.call(this, type, ...rest);
    };
    document.removeEventListener = function (type, ...rest) {
        if (type === 'keydown') window.keydownListeners.removed += 1;
        return removeEventListener.call(this, type, ...rest);
    };";

fn running_task() -> Task {
    make_task("1", TaskPhase::AgentRunning, CREATED_AT)
}

fn with_repo(test: impl AsyncFnOnce(&App)) {
    with_app([("/api/tasks", json!([running_task()])), github_repos(&["example/repo"])], test);
}

#[derive(Clone, Copy)]
enum Surface {
    NewTask,
    SpawnMany,
}

impl Surface {
    async fn open(self, app: &App, (width, height): (u32, u32)) -> Page {
        let page = app.page_with(viewport(width, height)).await;
        page.add_init_script(COUNT_KEYDOWN_LISTENERS).await;
        let (path, buttons): (_, &[&str]) = match self {
            Surface::NewTask => ("/tasks", &["New Task", "GH example/repo", "From pasted text"]),
            Surface::SpawnMany => ("/", &["New Container", "GH example/repo", "Spawn Many", "Pasted Text"]),
        };
        page.goto(path).await;
        for button in buttons {
            page.button(button).click().await;
        }
        page.css("textarea").appears().await;
        page
    }
}

fn hints_at(surface: Surface, field: &str, hints: [(&str, &str); 6]) {
    with_repo(async |app| {
        let page = surface.open(app, PHONE).await;
        for (attribute, expected) in hints {
            let value = page.css(field).attribute(attribute).await;
            assert_eq!(value.as_deref(), Some(expected), "{attribute}");
        }
    });
}

fn text_fields_do_not_zoom(surface: Surface) {
    with_repo(async |app| {
        for (screen, expected) in [(PHONE, "16px"), (DESKTOP, "14px")] {
            let page = surface.open(app, screen).await;
            for field in ["textarea", REPO_SEARCH] {
                assert_eq!(page.css(field).style("fontSize").await, expected, "{field} at {screen:?}");
            }
        }
    });
}

#[test]
fn the_new_task_textarea_asks_the_keyboard_for_predictive_prose_input() {
    hints_at(Surface::NewTask, "textarea", PROSE_HINTS);
}

#[test]
fn the_new_task_repo_search_input_asks_the_keyboard_not_to_correct_repo_slugs() {
    hints_at(Surface::NewTask, REPO_SEARCH, SEARCH_HINTS);
}

#[test]
fn new_task_text_fields_are_at_least_16px_on_phones_so_ios_does_not_zoom_on_focus_and_14px_on_desktop() {
    text_fields_do_not_zoom(Surface::NewTask);
}

#[test]
fn the_spawn_many_textarea_asks_the_keyboard_for_predictive_prose_input() {
    hints_at(Surface::SpawnMany, "textarea", PROSE_HINTS);
}

#[test]
fn the_spawn_many_repo_search_input_asks_the_keyboard_not_to_correct_repo_slugs() {
    hints_at(Surface::SpawnMany, REPO_SEARCH, SEARCH_HINTS);
}

#[test]
fn spawn_many_text_fields_are_at_least_16px_on_phones_so_ios_does_not_zoom_on_focus_and_14px_on_desktop() {
    text_fields_do_not_zoom(Surface::SpawnMany);
}

fn updates_do_not_disturb_typing(surface: Surface, update: impl Fn(usize) -> (AppEvent, String)) {
    with_repo(async |app| {
        let page = surface.open(app, PHONE).await;
        let textarea = page.css("textarea");
        textarea.click().await;
        textarea.type_text("First part").await;
        let listeners = async || page.eval::<Value>("() => ({ ...window.keydownListeners })", ()).await;
        let before = listeners().await;
        assert_ne!(before["added"], 0);

        for index in 0..5 {
            let (event, shown) = update(index);
            app.send(event);
            page.exact_text(&shown).first().appears().await;
        }

        assert_eq!(listeners().await, before);
        textarea.type_text(" and more").await;
        assert_eq!(textarea.value().await, "First part and more");
        assert!(textarea.is_focused().await);
    });
}

#[test]
fn task_updated_events_do_not_churn_the_open_new_task_modals_keydown_listener_or_disturb_typing() {
    updates_do_not_disturb_typing(Surface::NewTask, |index| {
        let task = running_task();
        let work_item = task.work_item.clone().map(|item| RepoWorkItem { title: format!("Update {index}"), ..item });
        let updated_at = format!("2026-01-01T00:00:0{}.000Z", index + 1);
        (AppEvent::TaskUpdated(Box::new(Task { work_item, updated_at, ..task })), format!("#1 Update {index}"))
    });
}

#[test]
fn container_updated_events_do_not_churn_the_open_new_container_modals_keydown_listener_or_disturb_typing() {
    updates_do_not_disturb_typing(Surface::SpawnMany, |index| {
        let name = format!("update-{index}");
        let container =
            crc_protocol::ManagedContainer { id: "container-1".into(), ..make_container(&name, CREATED_AT, "exited") };
        (AppEvent::ContainerUpdated(container), name)
    });
}
