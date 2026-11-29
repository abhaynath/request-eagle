use std::path::PathBuf;

use collection::{CollectionEditError, LinkedFolder, directory_name};
use gpui_kit::component::{WindowExt as _, notification::Notification};
use gpui_kit::*;

use super::panel::CollectionPanel;

impl CollectionPanel {
    /// Asks for folders to show as collections where they are, such as in a
    /// project's Git repository, and adds them. Each folder must be empty or
    /// hold a collection.
    pub fn open_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some("Open as Collection".into()),
        });

        cx.spawn_in(window, async move |this, cx| {
            let paths = match paths.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Err(error)) => {
                    let _ = this.update_in(cx, |_, window, cx| {
                        window.push_notification(
                            Notification::error(error.to_string())
                                .title("Couldn't open the folder picker"),
                            cx,
                        );
                    });
                    return;
                }
                // The picker was cancelled.
                _ => return,
            };

            // A large folder takes a while to read.
            let folders = cx
                .background_spawn(async move {
                    paths
                        .into_iter()
                        .map(|path| {
                            let folder = LinkedFolder::read(&path);
                            (path, folder)
                        })
                        .collect::<Vec<_>>()
                })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.link_folders(folders, window, cx)
            });
        })
        .detach();
    }

    fn link_folders(
        &mut self,
        folders: Vec<(PathBuf, Result<LinkedFolder, CollectionEditError>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut linked = None;

        for (path, folder) in folders {
            let result = folder.and_then(|folder| {
                self.collections
                    .update(cx, |collections, cx| collections.link(folder, cx))
            });

            match result {
                Ok(path) => linked = Some(path),
                Err(error) => window.push_notification(
                    Notification::error(error.to_string())
                        .title(format!("Couldn't open {}", directory_name(&path))),
                    cx,
                ),
            }
        }

        self.clear_transient_state();
        if let Some(path) = linked {
            analytics::capture("collection_folder_opened", serde_json::json!({}), cx);
            self.reveal(&path, None, window, cx);
            window.focus(&self.focus, cx);
        }

        cx.notify();
    }
}
