use std::future::Future;
use std::pin::Pin;

use crc_protocol::{
    AttachableReviewRequest, ConfigSummary, ConfigTemplate, QuickPrompt, RepoRef, RepoWorkItem, TASK_STEPS, Task,
    TaskConfigChoice,
};
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, RepoEntry, RepoList};
use crate::components::config_picker::ConfigTemplatePicker;
use crate::components::layout::PanelSpinner;
use crate::components::prose::ProseTextArea;
use crate::components::repo_picker::RepoPicker;
use crate::components::select::SelectOption;
use crate::config_choice::{ConfigPickerState, config_choice, default_config_picker, steps_after_issue};
use crate::hooks::use_modal;
use crate::task_text::{first_line, truncated};

const NOTICE_PREVIEW_LENGTH: usize = 60;
const SMALL_PRIMARY_BUTTON_CLASS: &str = "px-3 py-1.5 bg-indigo-600 hover:bg-indigo-500 text-white rounded-lg text-xs font-medium transition-colors disabled:opacity-50 disabled:cursor-not-allowed";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TaskMode {
    WorkItems,
    Text,
    QuickPrompt,
    ReviewRequest,
}

const TASK_MODES: [(TaskMode, &str); 4] = [
    (TaskMode::WorkItems, "From work items"),
    (TaskMode::Text, "From pasted text"),
    (TaskMode::QuickPrompt, "From quick-prompt"),
    (TaskMode::ReviewRequest, "From open PR/MR"),
];

impl TaskMode {
    fn starts_from_text(self) -> bool {
        matches!(self, TaskMode::Text | TaskMode::QuickPrompt)
    }
}

fn preview_text(text: &str) -> String {
    truncated(first_line(text.trim()).trim(), NOTICE_PREVIEW_LENGTH)
}

fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

#[derive(Clone, Debug, PartialEq)]
struct WorkItemChoice {
    item: RepoWorkItem,
    selected: bool,
}

type Pending<T> = Pin<Box<dyn Future<Output = api::Result<T>>>>;

#[derive(Clone, Copy)]
struct NewTask {
    mode: RwSignal<TaskMode>,
    repo: Memo<Option<RepoRef>>,
    config: Memo<Option<TaskConfigChoice>>,
    working: RwSignal<bool>,
    error: RwSignal<Option<String>>,
    notice: RwSignal<Option<String>>,
    created_count: RwSignal<usize>,
    on_created: Callback<Vec<Task>>,
    work_items: RwSignal<Option<Vec<WorkItemChoice>>>,
    pasted_text: RwSignal<String>,
    saved_text: RwSignal<Option<String>>,
    quick_prompts: RwSignal<Option<Vec<QuickPrompt>>>,
    quick_prompt_id: RwSignal<Option<String>>,
    new_prompt_text: RwSignal<String>,
    attachable: RwSignal<Option<Vec<AttachableReviewRequest>>>,
    review_request_id: RwSignal<Option<String>>,
    attach_work_item_id: RwSignal<String>,
    attachable_reloads: RwSignal<u32>,
}

impl NewTask {
    fn fail(self, message: impl Into<String>) {
        self.error.set(Some(message.into()));
    }

    fn begin(self) {
        self.working.set(true);
        self.error.set(None);
        self.notice.set(None);
    }

    fn record_created(self, tasks: Vec<Task>, message: String) {
        self.created_count.update(|count| *count += tasks.len());
        self.on_created.try_run(tasks);
        self.notice.set(Some(message));
    }

    fn selected_count(self) -> usize {
        self.work_items.with(|items| items.iter().flatten().filter(|choice| choice.selected).count())
    }

    fn selected_prompt(self) -> Option<QuickPrompt> {
        self.quick_prompt_id.with(|id| {
            self.quick_prompts
                .with(|prompts| prompts.iter().flatten().find(|prompt| Some(&prompt.id) == id.as_ref()).cloned())
        })
    }

    fn selected_attachable(self) -> Option<AttachableReviewRequest> {
        self.review_request_id.with(|id| {
            self.attachable.with(|entries| {
                entries.iter().flatten().find(|entry| Some(&entry.review_request.id) == id.as_ref()).cloned()
            })
        })
    }

    fn load_work_items(self) {
        let Some(repo) = self.repo.get_untracked() else { return };
        self.begin();
        spawn_local(async move {
            match api::fetch_repo_work_items(&repo).await {
                Ok(items) if items.is_empty() => self.fail("No open issues or work items found"),
                Ok(items) => self
                    .work_items
                    .set(Some(items.into_iter().map(|item| WorkItemChoice { item, selected: true }).collect())),
                Err(failure) => self.fail(format!("Failed to load work items: {failure}")),
            }
            self.working.set(false);
        });
    }

    fn create_from_work_items(self) {
        let (Some(config), Some(repo)) = (self.config.get_untracked(), self.repo.get_untracked()) else { return };
        let ids: Vec<String> = self.work_items.with_untracked(|items| {
            items.iter().flatten().filter(|choice| choice.selected).map(|choice| choice.item.id.clone()).collect()
        });
        if ids.is_empty() {
            self.fail("Select at least one work item");
            return;
        }
        self.begin();
        spawn_local(async move {
            match api::create_tasks(repo, ids, config).await {
                Ok(result) => {
                    let count = result.tasks.len();
                    if count > 0 {
                        let created = |id: &str| {
                            result.tasks.iter().filter_map(|task| task.work_item.as_ref()).any(|item| item.id == id)
                        };
                        self.work_items.update(|items| {
                            *items = items
                                .take()
                                .map(|items| items.into_iter().filter(|choice| !created(&choice.item.id)).collect())
                                .filter(|items: &Vec<_>| !items.is_empty());
                        });
                        self.record_created(result.tasks, format!("Created {count} task{}", plural(count)));
                    }
                    if !result.errors.is_empty() {
                        let reasons: Vec<&str> = result.errors.iter().map(|failed| failed.error.as_str()).collect();
                        self.fail(format!(
                            "Created {count} tasks; {} failed: {}",
                            result.errors.len(),
                            reasons.join("; ")
                        ));
                    }
                }
                Err(failure) => self.fail(format!("Failed to create tasks: {failure}")),
            }
            self.working.set(false);
        });
    }

    fn submit(self, created: Pending<Task>, message: String, on_success: impl FnOnce() + 'static) {
        self.begin();
        spawn_local(async move {
            match created.await {
                Ok(task) => {
                    self.record_created(vec![task], message);
                    on_success();
                }
                Err(failure) => self.fail(format!("Failed to create task: {failure}")),
            }
            self.working.set(false);
        });
    }

    fn create(self) {
        let (Some(config), Some(repo)) = (self.config.get_untracked(), self.repo.get_untracked()) else { return };
        match self.mode.get_untracked() {
            TaskMode::WorkItems => self.create_from_work_items(),
            TaskMode::Text => {
                let text = self.pasted_text.with_untracked(|text| text.trim().to_owned());
                let message = format!("Created task for \"{}\"", preview_text(&text));
                self.submit(Box::pin(api::create_task_from_text(repo, text, config)), message, || ());
            }
            TaskMode::QuickPrompt => {
                let Some(prompt) = untrack(|| self.selected_prompt()) else { return };
                let message = format!("Created task for \"{}\"", preview_text(&prompt.text));
                let launch = async move { api::launch_quick_prompt(&prompt.id, config).await };
                self.submit(Box::pin(launch), message, || ());
            }
            TaskMode::ReviewRequest => {
                let Some(entry) = untrack(|| self.selected_attachable()) else { return };
                let message = format!("Attached task to {}", entry.review_request.reference);
                let created = api::create_task_from_review_request(
                    repo,
                    entry.review_request.id,
                    self.attach_work_item_id.get_untracked(),
                    config,
                );
                self.submit(Box::pin(created), message, move || {
                    self.attachable_reloads.update(|reloads| *reloads += 1)
                });
            }
        }
    }

    fn save_prompt(self, text: String, on_saved: impl FnOnce(QuickPrompt) + 'static) {
        let Some(repo) = self.repo.get_untracked() else { return };
        self.begin();
        spawn_local(async move {
            match api::create_quick_prompt(repo, text).await {
                Ok(prompt) => on_saved(prompt),
                Err(failure) => self.fail(failure.to_string()),
            }
            self.working.set(false);
        });
    }

    fn save_new_prompt(self) {
        let text = self.new_prompt_text.with_untracked(|text| text.trim().to_owned());
        self.save_prompt(text, move |prompt| {
            self.quick_prompt_id.set(Some(prompt.id.clone()));
            self.quick_prompts.update(|prompts| prompts.get_or_insert_default().push(prompt));
            self.new_prompt_text.set(String::new());
        });
    }

    fn save_pasted_text(self) {
        let text = self.pasted_text.with_untracked(|text| text.trim().to_owned());
        self.save_prompt(text.clone(), move |_| self.saved_text.set(Some(text)));
    }

    fn remove_prompt(self, id: String) {
        self.begin();
        spawn_local(async move {
            match api::delete_quick_prompt(&id).await {
                Ok(()) => {
                    self.quick_prompts.update(|prompts| {
                        if let Some(prompts) = prompts {
                            prompts.retain(|prompt| prompt.id != id);
                        }
                    });
                    self.quick_prompt_id.update(|selected| {
                        if selected.as_ref() == Some(&id) {
                            *selected = None;
                        }
                    });
                }
                Err(failure) => self.fail(failure.to_string()),
            }
            self.working.set(false);
        });
    }

    fn is_current(self, mode: TaskMode, repo: &RepoRef) -> bool {
        self.mode.try_get_untracked() == Some(mode) && self.repo.try_get_untracked().flatten().as_ref() == Some(repo)
    }

    fn reload_quick_prompts(self) {
        self.quick_prompts.set(None);
        self.quick_prompt_id.set(None);
        let (TaskMode::QuickPrompt, Some(repo)) = (self.mode.get(), self.repo.get()) else { return };
        spawn_local(async move {
            let result = api::fetch_quick_prompts(&repo).await;
            if !self.is_current(TaskMode::QuickPrompt, &repo) {
                return;
            }
            match result {
                Ok(prompts) => self.quick_prompts.set(Some(prompts)),
                Err(failure) => self.fail(format!("Failed to load quick-prompts: {failure}")),
            }
        });
    }

    fn reload_attachable(self) {
        self.attachable.set(None);
        self.review_request_id.set(None);
        self.attach_work_item_id.set(String::new());
        let reload = self.attachable_reloads.get();
        let (TaskMode::ReviewRequest, Some(repo)) = (self.mode.get(), self.repo.get()) else { return };
        spawn_local(async move {
            let result = api::fetch_attachable_review_requests(&repo).await;
            let superseded = self.attachable_reloads.try_get_untracked() != Some(reload);
            if superseded || !self.is_current(TaskMode::ReviewRequest, &repo) {
                return;
            }
            match result {
                Ok(entries) => self.attachable.set(Some(entries)),
                Err(failure) => self.fail(format!("Failed to load open PRs/MRs: {failure}")),
            }
        });
    }

    fn submit_disabled(self) -> bool {
        match self.mode.get() {
            TaskMode::WorkItems => self.selected_count() == 0,
            TaskMode::Text => self.pasted_text.with(|text| text.trim().is_empty()),
            TaskMode::QuickPrompt => self.selected_prompt().is_none(),
            TaskMode::ReviewRequest => self.selected_attachable().is_none_or(|entry| entry.unusable_reason.is_some()),
        }
    }

    fn submit_label(self) -> String {
        if self.working.get() {
            return "Working...".to_owned();
        }
        match self.mode.get() {
            TaskMode::ReviewRequest => "Attach Task".to_owned(),
            TaskMode::Text | TaskMode::QuickPrompt => "Create Task".to_owned(),
            TaskMode::WorkItems => {
                let count = self.selected_count();
                format!("Create {count} Task{}", plural(count))
            }
        }
    }
}

fn text_panel(form: NewTask) -> impl IntoView {
    let is_saved =
        move || form.saved_text.with(|saved| form.pasted_text.with(|text| saved.as_deref() == Some(text.trim())));
    view! {
        <div class="space-y-2">
            <p class="text-xs text-slate-500">
                "An agent first explores the repository and opens an issue from your text; the task then shepherds that issue to a merged PR/MR."
            </p>
            <ProseTextArea value=form.pasted_text placeholder="Describe the feature or fix..." rows=8 />
            <div class="flex justify-end">
                <button
                    type="button"
                    on:click=move |_| form.save_pasted_text()
                    disabled=move || {
                        form.repo.with(Option::is_none) || form.working.get()
                            || form.pasted_text.with(|text| text.trim().is_empty()) || is_saved()
                    }
                    class="text-xs text-slate-400 hover:text-slate-100 disabled:opacity-50 disabled:cursor-not-allowed"
                >
                    {move || if is_saved() { "Saved as quick-prompt" } else { "Save as quick-prompt" }}
                </button>
            </div>
        </div>
    }
}

fn select_a_repository() -> AnyView {
    view! { <p class="text-xs text-slate-500">"Select a repository first."</p> }.into_any()
}

fn quick_prompt_row(form: NewTask, prompt: QuickPrompt) -> impl IntoView {
    let id = StoredValue::new(prompt.id);
    view! {
        <div class="flex items-start gap-2 px-3 py-2 hover:bg-slate-800">
            <label class="flex items-start gap-2 flex-1 min-w-0 text-sm text-slate-300 cursor-pointer">
                <input
                    type="radio"
                    name="quick-prompt"
                    prop:checked=move || {
                        form.quick_prompt_id.with(|selected| id.with_value(|id| selected.as_ref() == Some(id)))
                    }
                    on:change=move |_| form.quick_prompt_id.set(Some(id.get_value()))
                    class="mt-0.5 accent-indigo-500"
                />
                <span class="break-words whitespace-pre-wrap min-w-0">{prompt.text}</span>
            </label>
            {prompt
                .perpetual
                .then(|| {
                    view! {
                        <span
                            title="Relaunches itself whenever its last task finishes"
                            class="shrink-0 text-[10px] uppercase tracking-wide text-indigo-200 border border-indigo-500/50 rounded px-1.5 py-0.5"
                        >
                            "Perpetual"
                        </span>
                    }
                })}
            <button
                type="button"
                on:click=move |_| form.remove_prompt(id.get_value())
                disabled=form.working
                aria-label="Remove quick-prompt"
                class="text-slate-500 hover:text-rose-300 leading-none disabled:opacity-50"
            >
                "×"
            </button>
        </div>
    }
}

fn quick_prompt_panel(form: NewTask) -> impl IntoView {
    let loaded = Memo::new(move |_| form.quick_prompts.with(Option::is_some));
    let has_prompts = Memo::new(move |_| form.quick_prompts.with(|prompts| prompts.iter().flatten().next().is_some()));
    let list = move || {
        view! {
            <div
                role="radiogroup"
                aria-label="Quick-prompts"
                class="max-h-48 overflow-y-auto border border-slate-700 rounded-lg divide-y divide-slate-800"
            >
                <For
                    each=move || form.quick_prompts.get().unwrap_or_default()
                    key=|prompt| prompt.id.clone()
                    children=move |prompt| quick_prompt_row(form, prompt)
                />
            </div>
        }
    };
    let panel = move || {
        view! {
            <div class="space-y-2">
                <p class="text-xs text-slate-500">
                    "Saved prompts for this repository. The selected prompt is used like pasted text: an agent opens an issue from it, then the task shepherds that issue to a merged PR/MR."
                </p>
                <Show
                    when=move || has_prompts.get()
                    fallback=|| {
                        view! {
                            <p class="text-sm text-slate-400 border border-slate-700 rounded-lg px-3 py-2">
                                "No quick-prompts saved for this repository yet."
                            </p>
                        }
                    }
                >
                    {list}
                </Show>
                <textarea
                    prop:value=form.new_prompt_text
                    on:input:target=move |event| form.new_prompt_text.set(event.target().value())
                    placeholder="New quick-prompt..."
                    aria-label="New quick-prompt"
                    rows="3"
                    class="w-full bg-slate-800 border border-slate-700 text-slate-100 rounded-lg px-3 py-2 text-sm resize-y"
                ></textarea>
                <div class="flex justify-end">
                    <button
                        type="button"
                        on:click=move |_| form.save_new_prompt()
                        disabled=move || {
                            form.working.get() || form.new_prompt_text.with(|text| text.trim().is_empty())
                        }
                        class=SMALL_PRIMARY_BUTTON_CLASS
                    >
                        "Save prompt"
                    </button>
                </div>
            </div>
        }
    };
    move || match (form.repo.with(Option::is_some), loaded.get()) {
        (false, _) => select_a_repository(),
        (true, false) => view! { <PanelSpinner /> }.into_any(),
        (true, true) => panel().into_any(),
    }
}

fn attachable_row(form: NewTask, entry: AttachableReviewRequest) -> impl IntoView {
    let AttachableReviewRequest { review_request, work_items, unusable_reason } = entry;
    let id = StoredValue::new(review_request.id);
    let mentions: Vec<String> = work_items.iter().map(|item| item.reference.clone()).collect();
    let first_work_item = work_items.first().map(|item| item.id.clone()).unwrap_or_default();
    let unusable = unusable_reason.is_some();
    let colours =
        if unusable { "text-slate-500 cursor-not-allowed" } else { "text-slate-300 hover:bg-slate-800 cursor-pointer" };
    view! {
        <label class=format!("flex items-start gap-2 px-3 py-2 text-sm {colours}")>
            <input
                type="radio"
                name="review-request"
                prop:checked=move || {
                    form.review_request_id.with(|selected| id.with_value(|id| selected.as_ref() == Some(id)))
                }
                disabled=unusable
                on:change=move |_| {
                    form.review_request_id.set(Some(id.get_value()));
                    form.attach_work_item_id.set(first_work_item.clone());
                }
                class="mt-0.5 accent-indigo-500"
            />
            <span class="min-w-0 break-words">
                <span>{format!("{} {}", review_request.reference, review_request.title)}</span>
                <span class="block text-xs text-slate-500">{format!("Mentions {}", mentions.join(", "))}</span>
                {unusable_reason
                    .map(|reason| view! { <span class="block text-xs text-amber-300/80">{reason}</span> })}
            </span>
        </label>
    }
}

fn review_request_panel(form: NewTask) -> impl IntoView {
    let trackable =
        Memo::new(move |_| form.selected_attachable().map(|entry| entry.work_items).filter(|items| items.len() > 1));
    let tracked_item = move || {
        trackable.get().map(|items| {
            view! {
                <label class="flex flex-col gap-1 text-xs text-slate-400">
                    "Issue this task tracks"
                    <select
                        on:change:target=move |event| form.attach_work_item_id.set(event.target().value())
                        class="bg-slate-800 border border-slate-700 text-slate-100 rounded-lg px-3 py-2 text-sm"
                    >
                        {items
                            .into_iter()
                            .map(|item| {
                                view! {
                                    <SelectOption
                                        value=item.id
                                        label=format!("{} {}", item.reference, item.title)
                                        current=form.attach_work_item_id
                                    />
                                }
                            })
                            .collect_view()}
                    </select>
                </label>
            }
        })
    };
    let panel = move |entries: Vec<AttachableReviewRequest>| {
        let list = if entries.is_empty() {
            view! {
                <p class="text-sm text-slate-400 border border-slate-700 rounded-lg px-3 py-2">
                    "No open PRs/MRs that mention an open issue and are not already handled by a task."
                </p>
            }
            .into_any()
        } else {
            view! {
                <div
                    role="radiogroup"
                    aria-label="Open PRs/MRs"
                    class="max-h-48 overflow-y-auto border border-slate-700 rounded-lg divide-y divide-slate-800"
                >
                    {entries.into_iter().map(|entry| attachable_row(form, entry)).collect_view()}
                </div>
            }
            .into_any()
        };
        view! {
            <div class="space-y-2">
                <p class="text-xs text-slate-500">
                    "Attaches to an existing PR/MR and goes straight to review, rebase, CI fixes and comment addressing — no issue or implementation step."
                </p>
                {list}
                {tracked_item}
            </div>
        }
    };
    move || {
        if form.repo.with(Option::is_none) {
            return select_a_repository();
        }
        match form.attachable.get() {
            None => view! { <PanelSpinner /> }.into_any(),
            Some(entries) => panel(entries).into_any(),
        }
    }
}

fn work_item_row(form: NewTask, choice: WorkItemChoice) -> impl IntoView {
    let id = StoredValue::new(choice.item.id);
    let selected = move || {
        form.work_items.with(|items| {
            id.with_value(|id| items.iter().flatten().any(|choice| choice.item.id == *id && choice.selected))
        })
    };
    let select = move |selected: bool| {
        form.work_items.update(|items| {
            for choice in items.iter_mut().flatten().filter(|choice| id.with_value(|id| choice.item.id == *id)) {
                choice.selected = selected;
            }
        });
    };
    view! {
        <label class="flex items-start gap-2 px-3 py-2 text-sm text-slate-300 hover:bg-slate-800 cursor-pointer">
            <input
                type="checkbox"
                prop:checked=selected
                on:change:target=move |event| select(event.target().checked())
                class="mt-0.5 accent-indigo-500"
            />
            <span class="break-words">{format!("{} {}", choice.item.reference, choice.item.title)}</span>
        </label>
    }
}

fn work_items_panel(form: NewTask) -> impl IntoView {
    let loaded = Memo::new(move |_| form.work_items.with(Option::is_some));
    let total = move || form.work_items.with(|items| items.iter().flatten().count());
    let select_all = move |selected: bool| {
        form.work_items.update(|items| items.iter_mut().flatten().for_each(|choice| choice.selected = selected));
    };
    let load_button = move || {
        view! {
            <button
                type="button"
                on:click=move |_| form.load_work_items()
                disabled=move || {
                    form.config.with(Option::is_none) || form.repo.with(Option::is_none) || form.working.get()
                }
                class="w-full px-4 py-2 bg-indigo-600 hover:bg-indigo-500 text-white rounded-lg text-sm font-medium transition-colors disabled:opacity-50 disabled:cursor-not-allowed"
            >
                {move || if form.working.get() { "Loading..." } else { "Load Open Work Items" }}
            </button>
        }
    };
    view! {
        <Show when=move || loaded.get() fallback=load_button>
            <div class="space-y-2">
                <div class="flex items-center justify-between">
                    <span class="text-xs text-slate-400">
                        {move || format!("{} of {} selected", form.selected_count(), total())}
                    </span>
                    <div class="flex gap-2">
                        <button
                            type="button"
                            on:click=move |_| select_all(true)
                            class="text-xs text-slate-400 hover:text-slate-100"
                        >
                            "Select all"
                        </button>
                        <button
                            type="button"
                            on:click=move |_| select_all(false)
                            class="text-xs text-slate-400 hover:text-slate-100"
                        >
                            "Deselect all"
                        </button>
                    </div>
                </div>
                <div class="max-h-48 overflow-y-auto border border-slate-700 rounded-lg divide-y divide-slate-800">
                    <For
                        each=move || form.work_items.get().unwrap_or_default()
                        key=|choice| choice.item.id.clone()
                        children=move |choice| work_item_row(form, choice)
                    />
                </div>
            </div>
        </Show>
    }
}

fn mode_tabs(form: NewTask) -> impl IntoView {
    let tab = move |(mode, label): (TaskMode, &'static str)| {
        view! {
            <button
                type="button"
                on:click=move |_| {
                    if form.mode.get_untracked() != mode {
                        form.mode.set(mode);
                    }
                }
                class=move || {
                    let colours = if form.mode.get() == mode {
                        "bg-slate-700 text-slate-100"
                    } else {
                        "bg-slate-900 text-slate-400 hover:bg-slate-800"
                    };
                    format!("px-3 py-1.5 text-xs {colours}")
                }
            >
                {label}
            </button>
        }
    };
    view! {
        <div class="grid grid-cols-2 sm:grid-cols-4 gap-px bg-slate-700 border border-slate-700 rounded-lg overflow-hidden">
            {TASK_MODES.map(tab).collect_view()}
        </div>
    }
}

fn messages(form: NewTask) -> impl IntoView {
    let notice = move || {
        form.notice.get().map(|notice| {
            view! {
                <div
                    role="status"
                    class="text-emerald-300 text-sm bg-emerald-900/20 border border-emerald-800 rounded-lg p-3"
                >
                    {notice}
                </div>
            }
        })
    };
    let error = move || {
        form.error.get().map(|error| {
            view! {
                <div class="text-rose-300 text-sm bg-rose-900/20 border border-rose-800 rounded-lg p-3">{error}</div>
            }
        })
    };
    (notice, error)
}

#[component]
pub fn NewTaskModal(on_close: Callback<()>, on_created: Callback<Vec<Task>>) -> impl IntoView {
    let configs = RwSignal::new(Vec::<ConfigSummary>::new());
    let templates = RwSignal::new(Vec::<ConfigTemplate>::new());
    let picker = RwSignal::new(ConfigPickerState::default());
    let repos = RwSignal::new(RepoList::default());
    let selected_repo = RwSignal::new(None::<RepoEntry>);
    let loading = RwSignal::new(true);
    let mode = RwSignal::new(TaskMode::WorkItems);
    let steps =
        Memo::new(move |_| if mode.get().starts_from_text() { TASK_STEPS.to_vec() } else { steps_after_issue() });
    let form = NewTask {
        mode,
        repo: Memo::new(move |_| selected_repo.with(|selected| selected.as_ref().map(|entry| entry.repo.clone()))),
        config: Memo::new(move |_| picker.with(|picker| steps.with(|steps| config_choice(picker, steps)))),
        working: RwSignal::new(false),
        error: RwSignal::new(None),
        notice: RwSignal::new(None),
        created_count: RwSignal::new(0),
        on_created,
        work_items: RwSignal::new(None),
        pasted_text: RwSignal::new(String::new()),
        saved_text: RwSignal::new(None),
        quick_prompts: RwSignal::new(None),
        quick_prompt_id: RwSignal::new(None),
        new_prompt_text: RwSignal::new(String::new()),
        attachable: RwSignal::new(None),
        review_request_id: RwSignal::new(None),
        attach_work_item_id: RwSignal::new(String::new()),
        attachable_reloads: RwSignal::new(0),
    };
    use_modal(move || form.working.get_untracked(), on_close);

    spawn_local(async move {
        match futures::try_join!(api::fetch_configs(), api::fetch_config_templates(), api::fetch_repos()) {
            Ok((fetched_configs, fetched_templates, fetched_repos)) => {
                picker.set(default_config_picker(&fetched_templates, &fetched_configs));
                configs.set(fetched_configs);
                templates.set(fetched_templates);
                repos.set(fetched_repos);
            }
            Err(failure) => form.fail(format!("Failed to load data: {failure}")),
        }
        loading.set(false);
    });

    Effect::new(move |_| {
        form.repo.track();
        form.work_items.set(None);
        form.saved_text.set(None);
    });
    Effect::new(move |_| {
        form.repo.track();
        mode.track();
        form.notice.set(None);
    });
    Effect::new(move |_| form.reload_quick_prompts());
    Effect::new(move |_| form.reload_attachable());

    let panel = move || match mode.get() {
        TaskMode::Text => text_panel(form).into_any(),
        TaskMode::QuickPrompt => quick_prompt_panel(form).into_any(),
        TaskMode::ReviewRequest => review_request_panel(form).into_any(),
        TaskMode::WorkItems => work_items_panel(form).into_any(),
    };

    view! {
        <div
            class="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/75 backdrop-blur-sm"
            on:mousedown=move |event| {
                if event.target() == event.current_target() && !form.working.get_untracked() {
                    on_close.run(());
                }
            }
        >
            <div class="bg-slate-900 border border-slate-700 rounded-2xl shadow-2xl w-full max-w-2xl mx-4 max-h-[90vh] overflow-y-auto">
                <div class="flex items-center justify-between p-5 border-b border-slate-800">
                    <div>
                        <h2 class="text-lg font-semibold text-slate-100">"New Task"</h2>
                        <p class="text-xs text-slate-500 mt-0.5">
                            "Shepherds work from issue to merged PR/MR without further input."
                        </p>
                    </div>
                    <button
                        on:click=move |_| on_close.run(())
                        class="text-slate-400 hover:text-slate-100 text-xl leading-none"
                    >
                        "×"
                    </button>
                </div>
                <div class="p-5 space-y-4">
                    <Show
                        when=move || !loading.get()
                        fallback=|| {
                            view! {
                                <div class="flex justify-center py-8">
                                    <div class="animate-spin h-6 w-6 border-2 border-slate-500 border-t-transparent rounded-full"></div>
                                </div>
                            }
                        }
                    >
                        <ConfigTemplatePicker configs=configs templates=templates steps=steps picker=picker />
                        <RepoPicker repos=repos selected=selected_repo />
                        {mode_tabs(form)}
                        {panel}
                        {messages(form)}
                    </Show>
                </div>
                <div class="flex justify-end gap-3 p-5 border-t border-slate-800">
                    <button
                        on:click=move |_| on_close.run(())
                        class="px-4 py-2 text-sm text-slate-400 hover:text-slate-100 transition-colors"
                    >
                        {move || if form.created_count.get() > 0 { "Close" } else { "Cancel" }}
                    </button>
                    <button
                        on:click=move |_| form.create()
                        disabled=move || {
                            form.config.with(Option::is_none) || form.repo.with(Option::is_none) || form.working.get()
                                || loading.get() || form.submit_disabled()
                        }
                        class="px-4 py-2 bg-slate-700 hover:bg-slate-600 text-slate-100 rounded-lg text-sm font-medium transition-colors disabled:opacity-50 disabled:cursor-not-allowed"
                    >
                        {move || form.submit_label()}
                    </button>
                </div>
            </div>
        </div>
    }
}
