//! terrarium's site: what terrarium is for, and why someone would pick it.

mod code;
mod home;
mod playground;
mod shell;

/// The site's own classes (`style/`), which `trug build` writes.
#[path = "style.rs"]
mod class;

pub const GITHUB: &str = "https://github.com/udoprog/terrarium";
pub const DOCS: &str = "https://docs.rs/terrarium";
pub const CRATE: &str = "https://crates.io/crates/terrarium";

const ICON: &str = include_str!("../art/icon.svg");

use yew::prelude::*;

use sockel::{BrandLogo, Cluster, Gap, Justify};

/// GitHub's logo, beside a label that already says GitHub.
pub fn github_logo() -> Html {
    html! {
        <BrandLogo
            src={class::Icon::GitHubInvertocatBlack.url()}
            dark={class::Icon::GitHubInvertocatWhite.url()}
            alt="" />
    }
}

/// Shows the section the address names once the page is there to show it,
/// since the browser looks for it before it is rendered.
fn show_anchor() {
    let Some(window) = web_sys::window() else {
        return;
    };

    let hash = window.location().hash().unwrap_or_default();

    let Some(id) = hash.strip_prefix('#').filter(|id| !id.is_empty()) else {
        return;
    };

    if let Some(target) = window
        .document()
        .and_then(|document| document.get_element_by_id(id))
    {
        target.scroll_into_view();
    }
}

#[function_component]
fn App() -> Html {
    use_effect_with((), |()| show_anchor());

    html! {
        <>
            <header class={class::BAR}>
                <Cluster justify={Justify::Between} class={class::PAGE}>
                    <a href="#" class={class::BRAND}>
                        { Html::from_html_unchecked(AttrValue::Static(ICON)) }
                        { "terrarium" }
                    </a>
                    <Cluster tag="nav" gap={Gap::Loose}>
                        <a href="#shell" class={class::LINK}>{ "Shell" }</a>
                        <a href={DOCS} class={class::LINK}>{ "Docs" }</a>
                        <a href={GITHUB} class={class::LINK}>{ github_logo() }{ " GitHub" }</a>
                    </Cluster>
                </Cluster>
            </header>
            <home::Home />
            <footer class={class::SECTION}>
                <Cluster gap={Gap::Loose} justify={Justify::Center} class={class::PAGE}>
                    <a href={DOCS} class={class::LINK}>{ "Docs" }</a>
                    <a href={GITHUB} class={class::LINK}>{ github_logo() }{ " GitHub" }</a>
                    <a href={CRATE} class={class::LINK}>{ "crates.io" }</a>
                    <span class={class::QUIET}>{ "MIT or Apache-2.0" }</span>
                </Cluster>
            </footer>
        </>
    }
}

fn main() {
    yew::Renderer::<App>::new().render();
}
