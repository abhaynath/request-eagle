use collection::{Collections, SaveDestination};
use gpui_kit::component::{
    button::*,
    input::{Input, InputEvent, InputState},
    *,
};
use gpui_kit::{prelude::FluentBuilder as _, *};

use crate::main_view::MainView;

pub(crate) fn open(
    main: Entity<MainView>,
    collections: Entity<Collections>,
    tab_id: u64,
    name: Option<SharedString>,
    request: request::Request,
    window: &mut Window,
    cx: &mut App,
) {
    let dialog = cx.new(|cx| {
        // A request keeps the name given in its tab. Otherwise a gRPC request
        // is named after its method, such as SayHello.
        let target = match (&name, &request) {
            (Some(name), _) => name.as_ref(),
            (None, request::Request::Grpc(grpc)) => grpc
                .method
                .rsplit_once('/')
                .map_or(request.url(), |(_, method)| method),
            (None, _) => request.url(),
        }
        .trim();
        let suggested = if target.is_empty() {
            "New Request"
        } else {
            target
        };
        let name = cx.new(|cx| InputState::new(window, cx).default_value(suggested));
        let filter = cx
            .new(|cx| InputState::new(window, cx).placeholder("Search for a collection or folder"));
        let subscriptions = vec![notify_on_change(&name, cx), notify_on_change(&filter, cx)];
        let destinations = collections.read(cx).save_destinations();

        SaveRequestDialog {
            main,
            collections,
            tab_id,
            request,
            name,
            filter,
            destinations,
            selected: None,
            new_collection: None,
            error: None,
            _subscriptions: subscriptions,
        }
    });
    let name = dialog.read(cx).name.clone();
    window.open_dialog(cx, move |modal, window, _| {
        modal
            .title("Save request")
            .w(rems(35.).to_pixels(window.rem_size()))
            .overlay_closable(false)
            .child(dialog.clone())
    });
    name.update(cx, |name, cx| name.focus(window, cx));
}

fn notify_on_change(
    input: &Entity<InputState>,
    cx: &mut Context<SaveRequestDialog>,
) -> Subscription {
    cx.subscribe(input, |_, _, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change) {
            cx.notify();
        }
    })
}

fn chevron(cx: &App) -> Icon {
    Icon::new(IconName::ChevronRight)
        .size_3()
        .text_color(cx.theme().muted_foreground)
}

fn field_label(text: &'static str, cx: &App) -> Div {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

fn tagged_input(selector: &'static str, input: &Entity<InputState>, label: &'static str) -> Div {
    div()
        .debug_selector(move || selector.into())
        .child(Input::new(input).aria_label(label))
}

struct SaveRequestDialog {
    main: Entity<MainView>,
    collections: Entity<Collections>,
    tab_id: u64,
    request: request::Request,
    name: Entity<InputState>,
    filter: Entity<InputState>,
    destinations: Vec<SaveDestination>,
    selected: Option<usize>,
    /// The name of a collection to create when the request is saved. The
    /// collection is not created before that, so cancelling leaves nothing.
    new_collection: Option<Entity<InputState>>,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

enum Target {
    Existing(SaveDestination),
    NewCollection(String),
}

impl SaveRequestDialog {
    fn navigate(
        &mut self,
        destination: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected = destination;
        self.new_collection = None;
        self.filter
            .update(cx, |filter, cx| filter.set_value("", window, cx));
        self.error = None;
        cx.notify();
    }

    fn begin_new_collection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let default_name = self.collections.read(cx).free_collection_name();

        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx)
                .placeholder("New Collection")
                .default_value(default_name);
            input.select_all(window, cx);
            input.focus(window, cx);
            input
        });
        self._subscriptions.push(notify_on_change(&input, cx));

        self.selected = None;
        self.new_collection = Some(input);
        self.error = None;
        cx.notify();
    }

    /// Why the new collection cannot have the name typed for it.
    fn new_collection_problem(&self, cx: &App) -> Option<&'static str> {
        let name = self.new_collection.as_ref()?.read(cx).value();
        if name.trim().is_empty() {
            Some("Enter a collection name.")
        } else if self.collections.read(cx).collection_name_taken(&name) {
            Some("A collection with this name already exists.")
        } else {
            None
        }
    }

    fn target(&self, cx: &App) -> Option<Target> {
        if let Some(input) = &self.new_collection {
            return Some(Target::NewCollection(input.read(cx).value().to_string()));
        }

        self.selected
            .map(|index| Target::Existing(self.destinations[index].clone()))
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.new_collection_problem(cx).is_some() {
            return;
        }
        let Some(target) = self.target(cx) else {
            return;
        };
        let name = self.name.read(cx).value().to_string();

        let result =
            self.collections.update(cx, |collections, cx| match target {
                Target::Existing(destination) => {
                    // Files picked before the collection was known are stored relative to it.
                    let request = self.request.relative_to(&destination.collection);
                    collections.create_request_with(&destination.path, &name, request, cx)
                }
                Target::NewCollection(collection_name) => collections
                    .create_collection_with_request(&collection_name, &name, &self.request, cx),
            });
        let saved = result.map(|path| {
            let (location, file) = self
                .collections
                .read(cx)
                .request(&path)
                .expect("saved request exists");
            (location, file.request.clone())
        });
        match saved {
            Ok((location, request)) => {
                self.main.update(cx, |main, cx| {
                    main.attach_saved_request(self.tab_id, location, &request, window, cx)
                });
                window.close_dialog(cx);
            }
            Err(error) => {
                self.error = Some(format!("Could not save request: {error}"));
                cx.notify();
            }
        }
    }

    fn breadcrumbs(&self, current: Option<&SaveDestination>, cx: &Context<Self>) -> Div {
        let crumb = |target: Option<usize>, label: SharedString| {
            let (id, selector, muted): (ElementId, String, bool) = match target {
                None => (
                    "save-location-root".into(),
                    "save-location-root".into(),
                    true,
                ),
                Some(i) => (
                    ("save-location", i).into(),
                    format!("save-location-{i}"),
                    self.selected != Some(i),
                ),
            };
            Button::new(id)
                .debug_selector(move || selector)
                .ghost()
                .xsmall()
                .when(muted, |b| b.text_color(cx.theme().muted_foreground))
                .label(label)
                .on_click(cx.listener(move |this, _, window, cx| this.navigate(target, window, cx)))
        };

        let mut bar = h_flex().gap_1().child(crumb(None, "Collections".into()));
        if self.new_collection.is_some() {
            bar = bar
                .child(chevron(cx))
                .child(div().px_1().text_xs().child("New collection"));
        } else if let Some(current) = current {
            for (index, ancestor) in self
                .destinations
                .iter()
                .enumerate()
                .filter(|(_, destination)| current.path.starts_with(&destination.path))
            {
                bar = bar
                    .child(chevron(cx))
                    .child(crumb(Some(index), ancestor.name().into()));
            }
        }

        bar
    }

    fn destination_list(
        &self,
        query: &str,
        current: Option<&SaveDestination>,
        cx: &Context<Self>,
    ) -> Div {
        let theme = cx.theme();
        let visible: Vec<_> = self
            .destinations
            .iter()
            .enumerate()
            .filter(|(_, destination)| {
                let inside = match current {
                    Some(parent) => destination.path.parent() == Some(parent.path.as_path()),
                    None => destination.is_collection(),
                };
                inside && destination.name().to_lowercase().contains(query)
            })
            .collect();

        let empty_text = if !query.is_empty() {
            "No matching collections or folders."
        } else if self.selected.is_some() {
            "Save here, or choose another location above."
        } else {
            "Create a collection to save this request."
        };

        v_flex()
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius_tokens().md)
            .child(tagged_input(
                "save-location-filter",
                &self.filter,
                "Search collections and folders",
            ))
            .child(
                v_flex()
                    .id("save-destinations")
                    .h(rems(15.))
                    .overflow_y_scroll()
                    .when(visible.is_empty(), |list| {
                        list.child(
                            div()
                                .p_3()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(empty_text),
                        )
                    })
                    .children(visible.into_iter().map(|(index, destination)| {
                        let label = SharedString::from(destination.name());
                        Button::new(("save-destination", index))
                            .debug_selector(move || format!("save-destination-{index}"))
                            .ghost()
                            .w_full()
                            .accessibility_label(label.clone())
                            .child(
                                h_flex()
                                    .w_full()
                                    .gap_2()
                                    .child(Icon::new(IconName::Folder).size_4())
                                    .child(label)
                                    .child(div().flex_1())
                                    .child(chevron(cx)),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.navigate(Some(index), window, cx)
                            }))
                    })),
            )
    }
}

impl Render for SaveRequestDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let query = self.filter.read(cx).value().to_lowercase();
        let valid_name = !self.name.read(cx).value().trim().is_empty();
        let current = self.selected.map(|index| &self.destinations[index]);
        let new_collection_problem = self.new_collection_problem(cx);
        let has_target = self.selected.is_some() || self.new_collection.is_some();

        let location_body = match &self.new_collection {
            Some(input) => v_flex()
                .gap_1()
                .child(tagged_input(
                    "save-new-collection-name",
                    input,
                    "Collection name",
                ))
                .when_some(new_collection_problem, |field, problem| {
                    field.child(
                        div()
                            .debug_selector(|| "save-new-collection-problem".into())
                            .text_xs()
                            .text_color(theme.danger)
                            .child(problem),
                    )
                }),
            None => self.destination_list(&query, current, cx),
        };

        let footer =
            h_flex()
                .gap_2()
                .when(self.new_collection.is_none(), |footer| {
                    footer.child(
                        Button::new("save-new-collection")
                            .debug_selector(|| "save-new-collection".into())
                            .ghost()
                            .text_color(theme.muted_foreground)
                            .child(div().underline().child("New collection"))
                            .accessibility_label("New collection")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.begin_new_collection(window, cx)
                            })),
                    )
                })
                .child(div().flex_1())
                .child(
                    Button::new("confirm-save-request")
                        .debug_selector(|| "confirm-save-request".into())
                        .primary()
                        .label("Save")
                        .disabled(!valid_name || !has_target || new_collection_problem.is_some())
                        .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                )
                .child(
                    Button::new("cancel-save-request")
                        .debug_selector(|| "cancel-save-request".into())
                        .label("Cancel")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                );

        v_flex()
            .key_context("Workspace")
            .on_action(
                cx.listener(|this, _: &crate::actions::SaveRequest, window, cx| {
                    this.save(window, cx)
                }),
            )
            .debug_selector(|| "save-request-dialog".into())
            .gap_3()
            .child(
                v_flex()
                    .gap_1()
                    .child(field_label("Request name", cx))
                    .child(tagged_input(
                        "save-request-name",
                        &self.name,
                        "Request name",
                    )),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_1()
                            .child(field_label("Save to", cx))
                            .child(self.breadcrumbs(current, cx)),
                    )
                    .child(location_body),
            )
            .when_some(self.error.clone(), |view, error| {
                view.child(
                    div()
                        .debug_selector(|| "save-request-error".into())
                        .text_color(theme.danger)
                        .child(error),
                )
            })
            .child(footer)
    }
}
