use std::sync::Arc;

use gpui_kit::base::{SelectableText, Tabs};
use gpui_kit::component::{
    alert::Alert, button::*, progress::Progress, scroll::Scrollbar, tag::Tag, tooltip::Tooltip, *,
};
use gpui_kit::{prelude::FluentBuilder as _, *};
use request_eagle_theme::method_label;

use super::detail::empty_state;
use super::run::{Outcome, RunRequest, RunResult, count_label, duration_label, failure_summary};
use super::runner::{CollectionRunner, Run, RunStatus};
use super::setup::{svg_icon, wrapped_tooltip};
use crate::response_view::{ResponseView, badge, log_line, status_color};
use crate::ui;

/// Which results the list shows, as Postman's result tabs choose them.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) enum ResultFilter {
    #[default]
    All,
    Passed,
    Failed,
    Skipped,
    Errors,
    Console,
}

impl ResultFilter {
    fn shows(self, result: &RunResult) -> bool {
        match self {
            Self::All => true,
            Self::Passed => result.tests().any(|test| test.error.is_none()),
            Self::Failed => result.tests().any(|test| test.error.is_some()),
            Self::Skipped => matches!(result.outcome, Outcome::Skipped(_)),
            Self::Errors => result.is_error(),
            Self::Console => false,
        }
    }
}

#[derive(Clone, Copy)]
enum ResultRow {
    Iteration(usize),
    Result(usize),
    /// The request and script whose console lines follow.
    LogSource {
        result: usize,
        report: usize,
    },
    Log {
        result: usize,
        report: usize,
        log: usize,
    },
    Note(usize),
}

/// The rows of the results list for the chosen filter, and the selected
/// result's detail view.
pub(super) struct ResultsState {
    pub filter: ResultFilter,
    rows: Vec<ResultRow>,
    /// The iteration of the last result row, which starts a heading when it
    /// changes.
    iteration: Option<usize>,
    list: ListState,
    pub selected: Option<usize>,
    pub detail: Option<Entity<ResponseView>>,
    pub detail_task: Option<Task<()>>,
    /// Whether a result without a kept response shows its console rather
    /// than its tests.
    pub detail_console: bool,
}

impl Default for ResultsState {
    fn default() -> Self {
        Self {
            filter: ResultFilter::All,
            rows: Vec::new(),
            iteration: None,
            // Rows are measured as they render. Rendering below the visible
            // rows measures the next ones, so the list can scroll to its end.
            list: ListState::new(0, ListAlignment::Top, px(400.)),
            selected: None,
            detail: None,
            detail_task: None,
            detail_console: false,
        }
    }
}

impl ResultsState {
    pub fn clear_detail(&mut self) {
        self.selected = None;
        self.detail = None;
        self.detail_task = None;
    }

    /// Add the rows of the run's result at `index`.
    fn add(&mut self, run: &Run, index: usize) {
        let result = &run.results[index];
        // Why an iteration ended early follows the result that ended it.
        // Notes are kept in the order of their results.
        let notes = (run.notes.partition_point(|(after, _)| *after < index)
            ..run.notes.partition_point(|(after, _)| *after <= index))
            .map(ResultRow::Note);

        if self.filter == ResultFilter::Console {
            for (report_index, report) in result.scripts.iter().enumerate() {
                if report.logs.is_empty() {
                    continue;
                }

                self.rows.push(ResultRow::LogSource {
                    result: index,
                    report: report_index,
                });
                self.rows
                    .extend((0..report.logs.len()).map(|log| ResultRow::Log {
                        result: index,
                        report: report_index,
                        log,
                    }));
            }
            self.rows.extend(notes);
            return;
        }

        if !self.filter.shows(result) {
            return;
        }

        if self.iteration != Some(result.position.iteration) {
            self.iteration = Some(result.position.iteration);
            self.rows
                .push(ResultRow::Iteration(result.position.iteration));
        }
        self.rows.push(ResultRow::Result(index));
        if self.filter == ResultFilter::All {
            self.rows.extend(notes);
        }
    }
}

/// The request's name after its folders below the run's own `depth`.
/// A deep path keeps its first and last folder, and the folders give way
/// to the name when the row is narrow. The whole path is in a tooltip.
pub(super) fn request_title(
    id: impl Into<ElementId>,
    request: &RunRequest,
    depth: usize,
    cx: &App,
) -> Stateful<Div> {
    let folders = request.folders.get(depth..).unwrap_or_default();
    let shown = match folders {
        [first, .., last] if folders.len() > 2 => vec![first.clone(), "…".into(), last.clone()],
        folders => folders.to_vec(),
    };
    let path: SharedString = folders
        .iter()
        .chain([&request.name])
        .map(|part| part.as_str())
        .collect::<Vec<_>>()
        .join(" › ")
        .into();
    let long = folders.len() > 2 || path.chars().count() > 48;

    // Each folder keeps its space after it, so folders that give way
    // leave none behind.
    h_flex()
        .id(id)
        .min_w_0()
        .overflow_hidden()
        .when(!shown.is_empty(), |title| {
            title.child(
                h_flex()
                    .min_w_0()
                    .overflow_hidden()
                    .text_color(cx.theme().muted_foreground)
                    .children(shown.into_iter().map(|folder| {
                        h_flex()
                            .min_w_0()
                            .gap_1()
                            .child(div().min_w_0().truncate().child(folder))
                            .child(
                                Icon::new(IconName::ChevronRight)
                                    .size_3()
                                    .flex_none()
                                    .mr_1(),
                            )
                    })),
            )
        })
        .child(
            div()
                .flex_shrink_0()
                .min_w_0()
                .max_w_full()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .child(request.name.clone()),
        )
        .when(long, |title| {
            title.tooltip(move |window, cx| wrapped_tooltip(path.clone(), window, cx))
        })
}

impl CollectionRunner {
    /// Show the run's results for the chosen filter from the start.
    pub(super) fn reset_results(&mut self, cx: &mut Context<Self>) {
        self.results.rows.clear();
        self.results.iteration = None;

        if let Some(run) = &self.run {
            for index in 0..run.results.len() {
                self.results.add(run, index);
            }
        }
        self.results.list.reset(self.results.rows.len());
        cx.notify();
    }

    /// Show the result the run just added.
    pub(super) fn result_added(&mut self, cx: &mut Context<Self>) {
        let Some(run) = &self.run else {
            return;
        };
        let Some(index) = run.results.len().checked_sub(1) else {
            return;
        };

        let start = self.results.rows.len();
        self.results.add(run, index);
        let added = self.results.rows.len() - start;
        if added > 0 {
            self.results.list.splice(start..start, added);
        }
        cx.notify();
    }

    fn set_filter(&mut self, filter: ResultFilter, cx: &mut Context<Self>) {
        if self.results.filter != filter {
            self.results.filter = filter;
            self.reset_results(cx);
        }
    }

    pub(super) fn results_page(&self, run: &Run, cx: &Context<Self>) -> AnyElement {
        v_flex()
            .debug_selector(|| "runner-results".into())
            .size_full()
            .min_w_0()
            .min_h_0()
            .px_4()
            .pb_2()
            .gap_2()
            .text_sm()
            .child(self.results_header(run, cx))
            .child(summary_band(run, cx))
            .child(self.filters(run, cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .items_start()
                    .child(self.result_list(run, cx))
                    .when_some(self.results.selected, |content, index| {
                        content.child(self.detail_pane(run, index, cx))
                    }),
            )
            .into_any_element()
    }

    fn results_header(&self, run: &Run, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let ran = if run.started_at.date_naive() == chrono::Local::now().date_naive() {
            format!("Ran today at {}", run.started_at.format("%H:%M:%S"))
        } else {
            format!("Ran on {}", run.started_at.format("%B %-d at %H:%M:%S"))
        };
        // Outlined tags keep their text readable in every theme.
        let status = match run.status {
            RunStatus::Running => Some((Tag::info(), "Running")),
            RunStatus::Paused => Some((Tag::warning(), "Paused")),
            RunStatus::Stopped => Some((Tag::secondary(), "Stopped")),
            RunStatus::Complete if run.totals.errors > 0 => Some((Tag::danger(), "Error")),
            RunStatus::Complete => None,
        };
        let sending = run
            .in_flight()
            .filter(|_| run.status == RunStatus::Running)
            .map(|request| request.name.clone());
        let export_error = self
            .exported
            .as_ref()
            .and_then(|exported| exported.as_ref().err())
            .cloned();

        // The buttons move under the title rather than squeeze it out of a narrow pane.
        let title_row = h_flex()
            .min_h_10()
            .flex_wrap()
            .gap_x_2()
            .gap_y_1()
            .child(
                h_flex()
                    .flex_grow(1.)
                    .flex_basis(rems(12.))
                    .min_w_0()
                    .gap_2()
                    .child(
                        div()
                            .debug_selector(|| "run-results-title".into())
                            .min_w_0()
                            .truncate()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{} — Run results", self.title())),
                    )
                    .when_some(status, |title, (tag, label)| {
                        title.child(
                            div()
                                .debug_selector(|| "run-status".into())
                                .flex_none()
                                .child(tag.outline().small().child(label)),
                        )
                    }),
            )
            .child(self.header_actions(run, cx));

        let subtitle = h_flex()
            .min_w_0()
            .gap_1()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(div().flex_none().child(ran))
            .when(run.is_active(), |line| {
                line.child("·").child(div().flex_none().child(format!(
                    "Iteration {} of {}",
                    count_label(run.current_iteration() + 1),
                    count_label(run.iterations)
                )))
            })
            .when_some(sending, |line, name| {
                line.child("·").child(
                    div()
                        .debug_selector(|| "run-sending".into())
                        .min_w_0()
                        .truncate()
                        .child(format!("Sending “{name}”…")),
                )
            })
            .when(run.status == RunStatus::Stopped, |line| {
                line.child("·").child(
                    div()
                        .debug_selector(|| "run-stopped".into())
                        .flex_none()
                        .child(format!(
                            "Stopped after {} of {} requests",
                            count_label(run.results.len()),
                            count_label(run.planned().max(run.results.len()))
                        )),
                )
            })
            .when_some(export_error, |line, error| {
                line.child("·").child(
                    div()
                        .debug_selector(|| "run-export-error".into())
                        .min_w_0()
                        .truncate()
                        .text_color(theme.danger)
                        .child(error),
                )
            });

        let missing = (!run.missing.is_empty()).then(|| {
            let message = match run.missing.as_slice() {
                [name] => format!("“{name}” is no longer saved, so it did not run."),
                names => format!(
                    "{} requests are no longer saved, so they did not run: {}.",
                    names.len(),
                    names.join(", ")
                ),
            };
            div()
                .debug_selector(|| "run-missing".into())
                .pt_1()
                .child(Alert::warning("run-missing", message).small())
        });

        v_flex()
            .flex_none()
            .gap_1()
            .child(title_row)
            .child(subtitle)
            .children(missing)
    }

    /// Pause and Stop while the run goes on. Once it ends, the saved
    /// results, and running, changing or exporting the run.
    fn header_actions(&self, run: &Run, cx: &Context<Self>) -> impl IntoElement + use<> {
        let row = h_flex().flex_none().gap_2();

        if run.is_active() {
            let paused = run.status == RunStatus::Paused;
            let (icon, label) = if paused {
                (IconName::Play, "Resume")
            } else {
                (IconName::Pause, "Pause")
            };

            return row
                .child(
                    action_button("pause-run", icon, label).on_click(cx.listener(
                        move |this, _, window, cx| {
                            if paused {
                                this.resume(window, cx);
                            } else {
                                this.pause(cx);
                            }
                        },
                    )),
                )
                .child(
                    action_button("stop-run", svg_icon("icons/square.svg"), "Stop")
                        .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                );
        }

        let saved = self
            .exported
            .as_ref()
            .and_then(|exported| exported.as_ref().ok())
            .cloned();
        let preparing = self.preparing.is_some();

        row.when_some(saved, |row, path| {
            row.child(
                ui::saved_file_button("run-exported", path)
                    .max_w(rems(18.))
                    .icon(IconName::Check),
            )
        })
        .child(
            action_button("run-again", svg_icon("icons/square-play.svg"), "Run Again")
                .primary()
                .loading(preparing)
                .disabled(preparing)
                .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
        )
        .child(
            action_button("new-run", IconName::Plus, "New Run")
                .tooltip("Change the run configuration")
                .on_click(cx.listener(|this, _, _, cx| this.new_run(cx))),
        )
        .child(
            action_button(
                "export-results",
                svg_icon("icons/download.svg"),
                "Export Results",
            )
            .tooltip("Save the results as JSON")
            .on_click(cx.listener(|this, _, window, cx| this.export_results(window, cx))),
        )
    }

    fn filters(&self, run: &Run, cx: &Context<Self>) -> impl IntoElement + use<> {
        use ResultFilter::*;

        let theme = cx.theme();
        let totals = &run.totals;
        let (success, danger) = (Some(theme.success), Some(theme.danger));
        // Each tab counts the rows it lists.
        let filters = [
            (All, "All", run.results.len(), None),
            (Passed, "Passed", totals.passing_requests, success),
            (Failed, "Failed", totals.failing_requests, danger),
            (Skipped, "Skipped", totals.skipped, None),
            (Errors, "Errors", totals.errors, danger),
            (Console, "Console log", totals.logs + run.notes.len(), None),
        ];

        Tabs::new("run-result-filters")
            .flex()
            .flex_none()
            .flex_wrap()
            .gap_1()
            .pb_2()
            .border_b_1()
            .border_color(theme.border)
            .children(filters.into_iter().map(|(filter, label, count, color)| {
                let count_color = color
                    .filter(|_| count > 0)
                    .unwrap_or(theme.muted_foreground);

                ui::section_tab(label, self.results.filter == filter, cx)
                    .debug_selector(move || format!("run-filter-{label}"))
                    .child(div().text_color(count_color).child(count_label(count)))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_filter(filter, cx)))
            }))
    }

    fn result_list(&self, run: &Run, cx: &Context<Self>) -> impl IntoElement + use<> {
        div()
            .debug_selector(|| "run-result-list".into())
            .relative()
            .flex()
            .h_full()
            .min_w_0()
            .map(|pane| match self.results.selected {
                Some(_) => pane.w(relative(0.45)).flex_none(),
                None => pane.flex_1(),
            })
            .map(|pane| {
                if self.results.rows.is_empty() {
                    pane.child(empty_results(run, self.results.filter, cx))
                } else {
                    // The right padding keeps the badges clear of the scrollbar.
                    pane.child(
                        list(
                            self.results.list.clone(),
                            cx.processor(|this, index: usize, _, cx| this.result_row(index, cx)),
                        )
                        .size_full()
                        .pt_1()
                        .pr_3(),
                    )
                    .child(Scrollbar::vertical(&self.results.list))
                }
            })
    }

    fn result_row(&mut self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let (Some(run), Some(&row)) = (&self.run, self.results.rows.get(index)) else {
            return div().into_any_element();
        };
        let theme = cx.theme();

        match row {
            ResultRow::Iteration(iteration) => div()
                .pt_3()
                .pb_1()
                .px_2()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.muted_foreground)
                .child(format!("Iteration {}", count_label(iteration + 1)))
                .into_any_element(),
            ResultRow::Result(result) => self.result_block(run, result, cx).into_any_element(),
            ResultRow::LogSource { result, report } => {
                let run_result = &run.results[result];
                let request = &run.requests[run_result.position.index];

                div()
                    .w_full()
                    .min_w_0()
                    .px_2()
                    .pt_3()
                    .pb_1()
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "Iteration {} · {} · {}",
                        count_label(run_result.position.iteration + 1),
                        request.name,
                        run_result.scripts[report].label()
                    ))
                    .into_any_element()
            }
            ResultRow::Log {
                result,
                report,
                log,
            } => {
                let entry = &run.results[result].scripts[report].logs[log];

                log_line(("run-log", index), &entry.level, entry.message.clone(), cx)
                    .px_2()
                    .py_0p5()
                    .into_any_element()
            }
            ResultRow::Note(note) => h_flex()
                .w_full()
                .items_start()
                .px_2()
                .py_1p5()
                .gap_2()
                .child(badge("RUNNER", theme.warning, cx).mt_0p5())
                .child(div().flex_1().min_w_0().child(SelectableText::new(
                    ("run-note", index),
                    run.notes[note].1.clone(),
                )))
                .into_any_element(),
        }
    }

    fn result_block(
        &self,
        run: &Run,
        index: usize,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let result = &run.results[index];
        let request = &run.requests[result.position.index];
        let filter = self.results.filter;
        let selected = self.results.selected == Some(index);
        let (passed, failed) = result.test_counts();
        let url = result.url(request).to_owned();

        // The outcome follows the request's name: its status, then what its
        // tests found.
        let outcome = match &result.outcome {
            Outcome::Response { status, .. } => {
                badge(status.as_u16().to_string(), status_color(*status, cx), cx)
            }
            Outcome::Failed(_) => badge("No response", theme.danger, cx),
            Outcome::Skipped(_) => badge("Skipped", theme.muted_foreground, cx),
        };
        let counts = h_flex()
            .flex_none()
            .gap_2()
            .text_xs()
            .when(passed > 0, |counts| {
                counts.child(
                    div()
                        .text_color(theme.success)
                        .child(format!("{passed} passed")),
                )
            })
            .when(failed > 0, |counts| {
                counts.child(
                    div()
                        .text_color(theme.danger)
                        .child(format!("{failed} failed")),
                )
            });
        let lines = result_lines(result, filter, cx);
        let no_tests = lines.is_empty()
            && filter == ResultFilter::All
            && matches!(result.outcome, Outcome::Response { .. });

        v_flex()
            .id(("run-result", index))
            .debug_selector(move || format!("run-result-{index}"))
            .w_full()
            .px_2()
            .py_2()
            .gap_1()
            .rounded(theme.radius_tokens().md)
            .when(selected, |block| block.bg(theme.muted))
            .when(!selected, |block| {
                block.hover(|block| block.bg(theme.muted.opacity(0.5)))
            })
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap_2()
                    .child(
                        div()
                            .flex_none()
                            .child(method_label(result.method.as_str(), cx)),
                    )
                    .child(request_title(
                        ("run-result-title", index),
                        request,
                        self.folder_depth(),
                        cx,
                    ))
                    .child(outcome)
                    .child(counts),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(url),
            )
            .when(no_tests, |block| {
                block.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("No tests"),
                )
            })
            .when(!lines.is_empty(), |block| {
                block.child(v_flex().pt_1().gap_1p5().children(lines))
            })
            .on_click(cx.listener(move |this, _, window, cx| this.select_result(index, window, cx)))
    }
}

fn action_button(id: &'static str, icon: impl Into<Icon>, label: &'static str) -> Button {
    let icon: Icon = icon.into();

    Button::new(id)
        .debug_selector(move || id.into())
        .ghost()
        .small()
        .flex_none()
        .icon(icon)
        .label(label)
}

fn empty_results(run: &Run, filter: ResultFilter, cx: &App) -> AnyElement {
    if run.results.is_empty() && run.is_active() {
        return empty_state(
            ui::spinning_loader("run-first-request"),
            "Sending the first request",
            run.in_flight().map(|request| request.name.clone()),
        );
    }

    let (icon, title, description) = if run.results.is_empty() {
        (
            IconName::Inbox,
            "No results",
            Some("The run stopped before a request finished."),
        )
    } else {
        match filter {
            ResultFilter::All => (IconName::Inbox, "No results", None),
            ResultFilter::Passed => (IconName::Inbox, "No tests passed", None),
            ResultFilter::Failed => (IconName::CircleCheck, "No tests failed", None),
            ResultFilter::Skipped => (IconName::CircleCheck, "No requests were skipped", None),
            ResultFilter::Errors => (IconName::CircleCheck, "No errors", None),
            ResultFilter::Console => (
                IconName::Inbox,
                "Nothing was logged",
                Some("Use console.log() in your scripts to see output here."),
            ),
        }
    };

    empty_state(
        Icon::new(icon).text_color(cx.theme().muted_foreground),
        title,
        description.map(SharedString::from),
    )
}

fn result_lines(result: &RunResult, filter: ResultFilter, cx: &App) -> Vec<AnyElement> {
    use ResultFilter::*;

    let theme = cx.theme();
    let mut lines = Vec::new();
    let mut push = |tag, color, text: &str, error| {
        lines.push(result_line(tag, color, text, error, cx));
    };

    if matches!(filter, All | Errors | Skipped) {
        match &result.outcome {
            Outcome::Failed(message)
                if result.scripts.iter().all(|report| report.error.is_none()) =>
            {
                push("REQUEST", theme.danger, failure_summary(message), None);
            }
            Outcome::Skipped(reason) => push("SKIP", theme.muted_foreground, reason, None),
            _ => {}
        }
    }

    if matches!(filter, All | Errors) {
        for report in &result.scripts {
            if let Some(error) = &report.error {
                push(
                    "SCRIPT",
                    theme.danger,
                    &format!("{}: {error}", report.label()),
                    None,
                );
            }
        }
    }

    for test in result.tests() {
        let shown = match filter {
            All => true,
            Passed => test.error.is_none(),
            Failed => test.error.is_some(),
            _ => false,
        };
        if shown {
            let (tag, color) = match test.error {
                None => ("PASS", theme.success),
                Some(_) => ("FAIL", theme.danger),
            };
            push(tag, color, &test.name, test.error.as_deref());
        }
    }

    lines
}

/// A test or error under its request: a label, the first line of its
/// text and, for a failed test, the first line of why it failed. The
/// response's Test Results show the rest.
fn result_line(
    tag: &'static str,
    color: Hsla,
    text: &str,
    error: Option<&str>,
    cx: &App,
) -> AnyElement {
    let first_line = |text: &str| text.lines().next().unwrap_or_default().to_owned();

    h_flex()
        .w_full()
        .items_start()
        .gap_2()
        .child(badge(tag, color, cx).mt_0p5())
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(div().truncate().child(first_line(text)))
                .when_some(error, |test, error| {
                    let more = error.lines().count().saturating_sub(1);

                    test.child(
                        h_flex()
                            .min_w_0()
                            .gap_1()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(div().min_w_0().truncate().child(first_line(error)))
                            .when(more > 0, |error| {
                                error.child(div().flex_none().child(match more {
                                    1 => "+1 more line".to_owned(),
                                    more => format!("+{more} more lines"),
                                }))
                            }),
                    )
                }),
        )
        .into_any_element()
}

/// The run's environment, how long it took and what its tests found. The
/// cells keep their place as the numbers change during a run.
fn summary_band(run: &Run, cx: &App) -> impl IntoElement + use<> {
    fn cell(label: &'static str, min_width: f32, value: impl IntoElement, muted: Hsla) -> Div {
        v_flex()
            .flex_none()
            .min_w(rems(min_width))
            .gap_0p5()
            .child(div().text_xs().text_color(muted).child(label))
            .child(
                div()
                    .debug_selector(move || format!("run-summary-{label}"))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(value),
            )
    }

    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let totals = &run.totals;
    let environment = match &run.environment {
        Some(name) => {
            let tooltip = name.clone();

            div()
                .id("run-summary-environment")
                .max_w(rems(14.))
                .truncate()
                .child(name.clone())
                .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                .into_any_element()
        }
        None => div()
            .text_color(muted)
            .child("No environment")
            .into_any_element(),
    };
    let tests = if totals.tests() == 0 {
        div().text_color(muted).child("None")
    } else {
        h_flex()
            .gap_1()
            .child(
                div()
                    .text_color(theme.success)
                    .child(format!("{} passed", count_label(totals.passed))),
            )
            .child(div().text_color(muted).child("·"))
            .child(
                div()
                    .when(totals.failed > 0, |failed| failed.text_color(theme.danger))
                    .child(format!("{} failed", count_label(totals.failed))),
            )
    };
    let errors = div()
        .when(totals.errors > 0, |errors| errors.text_color(theme.danger))
        .child(count_label(totals.errors));
    let average = totals
        .average()
        .map_or_else(|| "–".to_owned(), duration_label);
    let progress = run.is_active().then(|| {
        let done = run.results.len() as f32 / run.planned().max(1) as f32;
        (done * 100.).min(100.)
    });

    v_flex()
        .debug_selector(|| "run-summary".into())
        .flex_none()
        .px_4()
        .py_2()
        .gap_2()
        .rounded(theme.radius_tokens().lg)
        .bg(theme.secondary)
        .child(
            h_flex()
                .flex_wrap()
                .gap_x_6()
                .gap_y_2()
                .font_features(FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
                .child(cell("Environment", 5.5, environment, muted))
                .child(cell("Iterations", 4., count_label(run.iterations), muted))
                .child(cell("Duration", 4., duration_label(run.duration()), muted))
                .child(cell("Tests", 8., tests, muted))
                .child(cell("Errors", 3., errors, muted))
                .child(cell("Avg. response", 5., average, muted)),
        )
        .when_some(progress, |band, progress| {
            band.child(
                Progress::new("run-progress")
                    .accessibility_label("Run progress")
                    .small()
                    .value(progress),
            )
        })
}
