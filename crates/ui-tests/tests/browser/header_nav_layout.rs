use crc_ui_tests::app::with_app;
use crc_ui_tests::page::{Find, Role, viewport};
use playwright_rs::{BrowserContextOptions, Viewport};
use serde::Deserialize;

use crate::NO_STUBS;

const SEGMENTS: [(&str, &str); 5] = [
    ("Containers", "/"),
    ("Tasks", "/tasks"),
    ("Quick-prompts", "/quick-prompts"),
    ("Watched", "/watched-repos"),
    ("Templates", "/config-templates"),
];
const ROUTES: [&str; 6] = ["/", "/tasks", "/tasks/task-1", "/quick-prompts", "/watched-repos", "/config-templates"];
const TOLERANCE: f64 = 0.5;

#[derive(Debug, Deserialize)]
struct Bounds {
    left: f64,
    right: f64,
    top: f64,
    bottom: f64,
}

impl Bounds {
    fn is_inside(&self, outer: &Bounds) -> bool {
        self.left >= outer.left - TOLERANCE
            && self.right <= outer.right + TOLERANCE
            && self.top >= outer.top - TOLERANCE
            && self.bottom <= outer.bottom + TOLERANCE
    }

    fn overlaps(&self, other: &Bounds) -> bool {
        self.left < other.right && other.left < self.right && self.top < other.bottom && other.top < self.bottom
    }
}

#[derive(Debug, Deserialize)]
struct Segment {
    label: String,
    href: String,
    bounds: Bounds,
    hit: String,
    #[serde(rename = "hitsSelf")]
    hits_self: bool,
}

#[derive(Debug, Deserialize)]
struct Action {
    label: String,
    bounds: Bounds,
}

#[derive(Debug, Deserialize)]
struct Header {
    nav: Bounds,
    segments: Vec<Segment>,
    actions: Vec<Action>,
    #[serde(rename = "contentWidth")]
    content_width: f64,
}

const MEASURE: &str = "() => {
    const nav = document.querySelector('header nav');
    const label = (node) => node.textContent.trim();
    const bounds = (node) => node.getBoundingClientRect().toJSON();
    const segments = [...nav.querySelectorAll('a')].map((link) => {
        const { left, top, width, height } = link.getBoundingClientRect();
        const hit = document.elementFromPoint(left + width / 2, top + height / 2);
        return {
            label: label(link),
            href: link.getAttribute('href'),
            bounds: bounds(link),
            hit: hit ? `<${hit.tagName.toLowerCase()}> ${label(hit)}` : 'nothing (the point lies outside the viewport)',
            hitsSelf: hit !== null && link.contains(hit),
        };
    });
    return {
        nav: bounds(nav),
        segments,
        actions: [...document.querySelectorAll('header button')].map((button) => ({ label: label(button), bounds: bounds(button) })),
        contentWidth: document.documentElement.scrollWidth,
    };
}";

fn device(width: u32, height: u32) -> BrowserContextOptions {
    let is_phone = width < 768;
    BrowserContextOptions::builder()
        .viewport(Viewport { width, height })
        .has_touch(is_phone)
        .is_mobile(is_phone)
        .build()
}

fn every_page_renders_every_nav_segment_unclipped_and_tappable(width: u32, height: u32) {
    with_app(NO_STUBS, async |app| {
        let page = app.page_with(device(width, height)).await;
        for path in ROUTES {
            page.goto(path).await;
            page.css("header nav").appears().await;
            let header: Header = page.eval(MEASURE, ()).await;
            let at = format!("{path} at {width}x{height}");

            let segments: Vec<_> = header.segments.iter().map(|segment| (&*segment.label, &*segment.href)).collect();
            assert_eq!(segments, SEGMENTS, "{at}");
            let screen = Bounds { left: 0.0, top: 0.0, right: width.into(), bottom: height.into() };
            for Segment { label, bounds, hit, hits_self, .. } in &header.segments {
                assert!(bounds.right > bounds.left && bounds.bottom > bounds.top, "{at}: {label} has zero size");
                assert!(bounds.is_inside(&header.nav), "{at}: {label} {bounds:?} is clipped by {:?}", header.nav);
                assert!(bounds.is_inside(&screen), "{at}: {label} {bounds:?} lies outside the screen");
                assert!(hits_self, "{at}: tapping the centre of {label} hits {hit}");
                for action in &header.actions {
                    assert!(!action.bounds.overlaps(bounds), "{at}: {} overlaps {label}", action.label);
                }
            }
            let content_width = header.content_width;
            assert!(content_width <= f64::from(width) + TOLERANCE, "{at}: {content_width}px of content scrolls");
        }
    });
}

#[test]
fn every_page_on_a_small_phone_renders_every_nav_segment_unclipped_and_tappable() {
    every_page_renders_every_nav_segment_unclipped_and_tappable(320, 568);
}

#[test]
fn every_page_on_an_iphone_13_renders_every_nav_segment_unclipped_and_tappable() {
    every_page_renders_every_nav_segment_unclipped_and_tappable(390, 844);
}

#[test]
fn every_page_on_a_pixel_7_renders_every_nav_segment_unclipped_and_tappable() {
    every_page_renders_every_nav_segment_unclipped_and_tappable(412, 915);
}

#[test]
fn every_page_on_a_tablet_renders_every_nav_segment_unclipped_and_tappable() {
    every_page_renders_every_nav_segment_unclipped_and_tappable(768, 1024);
}

#[test]
fn every_page_on_a_desktop_renders_every_nav_segment_unclipped_and_tappable() {
    every_page_renders_every_nav_segment_unclipped_and_tappable(1280, 800);
}

#[test]
fn the_phone_width_nav_navigates_between_every_segment_when_tapped_at_its_own_coordinates() {
    with_app(NO_STUBS, async |app| {
        let page = app.open_with(device(390, 844), "/").await;
        for (label, path) in SEGMENTS.into_iter().cycle().skip(1).take(SEGMENTS.len()) {
            let bounds = page.css("header nav").exact_role(Role::Link, label).bounds().await;
            page.tap_at(bounds.x + bounds.width / 2.0, bounds.y + bounds.height / 2.0).await;
            page.until_path(path).await;
        }
    });
}

#[test]
fn the_active_segment_is_marked_for_assistive_technology() {
    with_app(NO_STUBS, async |app| {
        let page = app.page_with(viewport(390, 844)).await;
        for (path, segment) in
            ROUTES.into_iter().zip(["Containers", "Tasks", "Tasks", "Quick-prompts", "Watched", "Templates"])
        {
            page.goto(path).await;
            page.css("header nav a[aria-current='page']").come_to_read(&[segment]).await;
        }
    });
}
