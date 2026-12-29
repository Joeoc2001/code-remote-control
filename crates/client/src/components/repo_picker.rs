use crc_protocol::RepoSource;
use leptos::prelude::*;

use crate::api::{RepoEntry, RepoList};
use crate::components::pick_list::PickList;
use crate::components::select::SelectOption;
use crate::task_order::ref_key;

#[component]
pub fn SourceTag(source: RepoSource) -> impl IntoView {
    let label = match source {
        RepoSource::Gitlab => "GL",
        RepoSource::Github => "GH",
    };
    view! {
        <span class="badge badge-neutral badge-xs mr-2 font-semibold">
            {label}
        </span>
    }
}

fn repo_button(entry: RepoEntry, selected: RwSignal<Option<RepoEntry>>) -> impl IntoView {
    let RepoEntry { repo, description } = entry.clone();
    let is_selected = Memo::new({
        let repo = repo.clone();
        move |_| selected.with(|selected| selected.as_ref().is_some_and(|selected| selected.repo == repo))
    });
    view! {
        <button
            on:click=move |_| selected.set(Some(entry.clone()))
            aria-pressed=move || is_selected.get().to_string()
            class=move || {
                let colours = if is_selected.get() {
                    "bg-primary/20"
                } else {
                    "hover:bg-base-content/10"
                };
                format!("w-full cursor-pointer px-3 py-2 text-left text-sm {colours}")
            }
        >
            <div class="flex items-center">
                <SourceTag source=repo.repo_source />
                <span class="font-medium">{repo.repo_full_name}</span>
            </div>
            {description
                .filter(|description| !description.is_empty())
                .map(|description| {
                    view! { <div class="mt-0.5 truncate text-xs text-base-content/60">{description}</div> }
                })}
        </button>
    }
}

#[component]
pub fn RepoPicker(#[prop(into)] repos: Signal<RepoList>, selected: RwSignal<Option<RepoEntry>>) -> impl IntoView {
    let search = RwSignal::new(String::new());
    let source_filter = RwSignal::new("all".to_owned());
    let gitlab_configured = Memo::new(move |_| repos.with(|repos| repos.gitlab_configured));
    let filtered = Memo::new(move |_| {
        let search = search.get().to_lowercase();
        let source = source_filter.get();
        repos.with(|repos| {
            repos
                .entries
                .iter()
                .filter(|entry| entry.repo.repo_full_name.to_lowercase().contains(&search))
                .filter(|entry| source == "all" || entry.repo.repo_source.into_str() == source)
                .cloned()
                .collect::<Vec<_>>()
        })
    });

    view! {
        <div>
            <label class="block text-sm font-medium mb-1">"Repository"</label>
            <div class="flex gap-2 mb-2">
                <input
                    {..leptos::attr::custom::custom_attribute("autocorrect", "off")}
                    type="search"
                    placeholder="Search repositories..."
                    prop:value=search
                    on:input:target=move |event| search.set(event.target().value())
                    autocapitalize="none"
                    spellcheck="false"
                    autocomplete="off"
                    enterkeyhint="search"
                    class="input min-w-0 flex-1 text-base sm:text-sm"
                />
                <Show when=move || gitlab_configured.get()>
                    <select
                        on:change:target=move |event| source_filter.set(event.target().value())
                        class="select w-auto"
                    >
                        <SelectOption value="all" label="All" current=source_filter />
                        <SelectOption value="github" label="GitHub" current=source_filter />
                        <SelectOption value="gitlab" label="GitLab" current=source_filter />
                    </select>
                </Show>
            </div>
            <PickList>
                <Show
                    when=move || filtered.with(|filtered| !filtered.is_empty())
                    fallback=|| view! { <div class="p-3 text-sm text-base-content/60">"No repositories found"</div> }
                >
                    <For
                        each=move || filtered.get()
                        key=|entry| (ref_key(&entry.repo), entry.description.clone())
                        children=move |entry| repo_button(entry, selected)
                    />
                </Show>
            </PickList>
        </div>
    }
}
