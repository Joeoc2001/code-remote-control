use crc_protocol::RepoSource;
use leptos::prelude::*;

use crate::api::{RepoEntry, RepoList};
use crate::components::select::SelectOption;
use crate::task_order::ref_key;

#[component]
pub fn SourceTag(source: RepoSource) -> impl IntoView {
    let label = match source {
        RepoSource::Gitlab => "GL",
        RepoSource::Github => "GH",
    };
    view! {
        <span class="mr-2 text-[10px] font-semibold uppercase px-1.5 py-0.5 rounded bg-slate-700 text-slate-300">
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
    let (tag, tag_colours) = match repo.repo_source {
        RepoSource::Gitlab => ("GL", "bg-orange-900/40 text-orange-300"),
        RepoSource::Github => ("GH", "bg-slate-700 text-slate-300"),
    };
    view! {
        <button
            on:click=move |_| selected.set(Some(entry.clone()))
            class=move || {
                let colours = if is_selected.get() {
                    "bg-slate-700/40 text-slate-100"
                } else {
                    "text-slate-300 hover:bg-slate-800"
                };
                format!("w-full text-left px-3 py-2 text-sm border-b border-slate-800 last:border-0 transition-colors {colours}")
            }
        >
            <div class="flex items-center gap-2">
                <span class=format!("text-[10px] font-semibold uppercase px-1.5 py-0.5 rounded {tag_colours}")>{tag}</span>
                <span class="font-medium">{repo.repo_full_name}</span>
            </div>
            {description
                .filter(|description| !description.is_empty())
                .map(|description| {
                    view! { <div class="text-xs text-slate-500 mt-0.5 truncate ml-8">{description}</div> }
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
            <label class="block text-sm font-medium text-slate-300 mb-1">"Repository"</label>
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
                    class="flex-1 min-w-0 bg-slate-800 border border-slate-700 text-slate-100 rounded-lg px-3 py-2 text-base sm:text-sm"
                />
                <Show when=move || gitlab_configured.get()>
                    <select
                        on:change:target=move |event| source_filter.set(event.target().value())
                        class="bg-slate-800 border border-slate-700 text-slate-100 rounded-lg px-3 py-2 text-sm"
                    >
                        <SelectOption value="all" label="All" current=source_filter />
                        <SelectOption value="github" label="GitHub" current=source_filter />
                        <SelectOption value="gitlab" label="GitLab" current=source_filter />
                    </select>
                </Show>
            </div>
            <div class="max-h-48 overflow-y-auto border border-slate-700 rounded-lg">
                <Show
                    when=move || filtered.with(|filtered| !filtered.is_empty())
                    fallback=|| view! { <div class="p-3 text-sm text-slate-500">"No repositories found"</div> }
                >
                    <For
                        each=move || filtered.get()
                        key=|entry| (ref_key(&entry.repo), entry.description.clone())
                        children=move |entry| repo_button(entry, selected)
                    />
                </Show>
            </div>
        </div>
    }
}
