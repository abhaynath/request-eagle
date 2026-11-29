use gpui_kit::*;
use serde_json::{Value, json};

use super::run::Outcome;
use super::runner::{CollectionRunner, Run};
use crate::ui;

/// A run's results as JSON: its summary, then each request it sent with its
/// outcome and tests.
fn report(name: &str, run: &Run) -> Value {
    let results = run
        .results
        .iter()
        .map(|result| {
            let request = &run.requests[result.position.index];
            let (status, time, skipped, error) = match &result.outcome {
                Outcome::Response {
                    status, elapsed, ..
                } => (Some(status.as_u16()), Some(elapsed.as_millis()), None, None),
                Outcome::Skipped(reason) => (None, None, Some(reason), None),
                Outcome::Failed(message) => (None, None, None, Some(message)),
            };

            json!({
                "iteration": result.position.iteration + 1,
                "id": request.id,
                "name": request.name,
                "folders": request.folders,
                "method": result.method.as_str(),
                "url": result.url(request),
                "status": status,
                "time": time,
                "skipped": skipped,
                "error": error,
                "scriptErrors": result
                    .scripts
                    .iter()
                    .filter_map(|report| {
                        report
                            .error
                            .as_ref()
                            .map(|error| format!("{}: {error}", report.label()))
                    })
                    .collect::<Vec<_>>(),
                "tests": result
                    .tests()
                    .map(|test| json!({
                        "name": test.name,
                        "passed": test.error.is_none(),
                        "error": test.error,
                    }))
                    .collect::<Vec<_>>(),
            })
        })
        .collect::<Vec<_>>();

    json!({
        "name": name,
        "source": "Runner",
        "environment": run.environment.as_deref().unwrap_or("none"),
        "startedAt": run.started_at.to_rfc3339(),
        "iterations": run.iterations,
        "duration": run.duration().as_millis(),
        "totalPass": run.totals.passed,
        "totalFail": run.totals.failed,
        "results": results,
    })
}

impl CollectionRunner {
    /// Save the run's results to a JSON file the user chooses.
    pub(super) fn export_results(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(run) = &self.run else {
            return;
        };

        let report = report(&self.name, run);
        ui::save_file(
            &format!("{} run.json", self.name),
            "Could not export the results",
            window,
            cx,
            move || serde_json::to_vec_pretty(&report).map_err(Into::into),
            |this, saved, cx| {
                this.exported = Some(saved);
                cx.notify();
            },
        )
        .detach();
    }
}
