//! Shared layout, cached sub-views, URL validation and authorization helpers
//! for HTTP, gRPC and WebSocket request drafts.

use collection::SavedLocation;
use environment::EnvironmentSessions;
use gpui_kit::component::{
    input::{InputGroupAddon, InputGroupAddonAlignment},
    resizable::{ResizableState, resizable_panel, v_resizable},
    scroll::ScrollableElement as _,
    *,
};
use gpui_kit::*;
use request::Auth;

use crate::Environments;
use crate::auth_editor::{AuthEditor, Inherited};
use crate::storage::Storage;
use crate::variables::VariableScope;

/// Caches a sub-region of a draft (such as its address bar or section tabs)
/// independently of its response or message log, so frequent stream updates do
/// not redraw unchanged editing controls.
pub(crate) struct CachedView<T: 'static>(
    WeakEntity<T>,
    fn(&mut T, &mut Window, &mut Context<T>) -> AnyElement,
);

impl<T: 'static> CachedView<T> {
    pub(crate) fn new(
        owner: WeakEntity<T>,
        render: fn(&mut T, &mut Window, &mut Context<T>) -> AnyElement,
        cx: &mut App,
    ) -> Entity<Self> {
        cx.new(|_| Self(owner, render))
    }
}

impl<T: 'static> Render for CachedView<T> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.0
            .update(cx, |owner, cx| (self.1)(owner, window, cx))
            .unwrap_or_else(|_| div().into_any_element())
    }
}

/// The three-part layout shared by HTTP, gRPC and WebSocket drafts: a cached
/// address bar above a vertical split between the cached configuration pane and
/// the response or message log.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draft_layout(
    selector: &'static str,
    split_id: &'static str,
    split: &Entity<ResizableState>,
    top_size: Rems,
    top_min: Rems,
    address: impl Into<AnyView>,
    configuration: impl Into<AnyView>,
    bottom: impl IntoElement,
    window: &Window,
) -> Div {
    let rem = window.rem_size();

    v_flex()
        .debug_selector(move || selector.into())
        .size_full()
        .min_w_0()
        .px_4()
        .pb_2()
        .gap_2()
        .text_sm()
        .child(
            address
                .into()
                .cached(StyleRefinement::default().w_full().h_20().flex_none()),
        )
        .child(
            div().flex_1().min_h_0().overflow_hidden().child(
                v_resizable(split_id)
                    .with_state(split)
                    .child(
                        resizable_panel()
                            .size(top_size.to_pixels(rem))
                            .size_range(top_min.to_pixels(rem)..rems(75.).to_pixels(rem))
                            .child(
                                configuration
                                    .into()
                                    .cached(StyleRefinement::default().size_full()),
                            ),
                    )
                    .child(
                        resizable_panel()
                            .size_range(rems(12.).to_pixels(rem)..Pixels::MAX)
                            .child(bottom),
                    ),
            ),
        )
}

/// The shared configuration container rendered inside a draft's top split pane.
pub(crate) fn section_pane(
    content_id: &'static str,
    tabs: impl IntoElement,
    content: impl IntoElement,
) -> AnyElement {
    v_flex()
        .size_full()
        .min_h_0()
        .min_w_0()
        .gap_2()
        .pb_3()
        .child(tabs)
        .child(
            div()
                .id(content_id)
                .debug_selector(move || content_id.into())
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .child(content),
        )
        .into_any_element()
}

/// Inline-end validation addon shown inside a draft's URL bar when sent empty.
pub(crate) fn url_missing_addon(
    id: &'static str,
    message: &'static str,
    cx: &App,
) -> InputGroupAddon {
    InputGroupAddon::new(id)
        .align(InputGroupAddonAlignment::InlineEnd)
        // Shares the empty URL's room, so both shrink in narrow windows.
        .flex_1()
        .min_w_0()
        .justify_end()
        .pr_3()
        .text_color(cx.theme().danger)
        .child(
            div()
                .debug_selector(move || id.into())
                .truncate()
                .child(message),
        )
}

/// Create a draft's `VariableScope` and subscribe it to active-environment changes.
pub(crate) fn variable_scope<T: 'static>(
    storage: &Storage,
    sessions: &EnvironmentSessions,
    environments: Option<Entity<Environments>>,
    cx: &mut Context<T>,
) -> (Entity<VariableScope>, Option<Subscription>) {
    let path = storage.location().map(SavedLocation::environment_path);
    let scope = cx.new(|_| VariableScope::for_path(path, sessions, environments.clone()));
    let subscription = VariableScope::observe_environments(&scope, environments.as_ref(), cx);

    (scope, subscription)
}

/// The authorization a draft sends: its own, or its collection's while it
/// inherits it.
pub(crate) fn effective_auth(auth: &Auth, inherited: Option<&Inherited>) -> Auth {
    match (auth, inherited) {
        (Auth::Inherit, Some(inherited)) => inherited.auth.clone(),
        (auth, _) => auth.clone(),
    }
}

/// Reload the collection's authorization and forward changes to `auth` if
/// created. Returns whether the inherited authorization changed.
pub(crate) fn update_inherited(
    slot: &mut Option<Inherited>,
    storage: &Storage,
    variables: &Entity<VariableScope>,
    auth: Option<&Entity<AuthEditor>>,
    cx: &mut App,
) -> bool {
    let inherited = storage.location().map(|location| Inherited {
        name: location.collection_name().into(),
        auth: variables.read(cx).collection_auth(),
    });
    if inherited == *slot {
        return false;
    }

    *slot = inherited;
    if let Some(auth) = auth {
        let inherited = slot.clone();
        auth.update(cx, |auth, cx| auth.set_inherited(inherited, cx));
    }

    true
}
