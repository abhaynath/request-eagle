use gpui_kit::{App, actions};

pub use tab_ui::SendRequest;

actions!(
    workspace,
    [
        ToggleLeftSidebar,
        ToggleCommandPalette,
        FocusSidebarSearch,
        OpenSettings,
        OpenGeneralSettings,
        OpenCookies,
        OpenEnvironmentSelector,
        NewCollection,
        ImportCollection,
        OpenCollectionFolder,
        ToggleGitPanel,
        GitCommit,
        GitPull,
        GitPush,
        GitSync,
        NewFlow,
        SaveRequest,
        FocusUrl,
        // Keep the existing action name so saved keyboard shortcuts continue
        // to work. gRPC requests are copied as grpcurl.
        CopyAsCurl,
        NewTab,
        NewGrpcTab,
        NewWebSocketTab,
        CloseTab,
        RenameTab,
        PreviousTab,
        NextTab,
        SelectTab1,
        SelectTab2,
        SelectTab3,
        SelectTab4,
        SelectTab5,
        SelectTab6,
        SelectTab7,
        SelectTab8,
        SelectLastTab,
    ]
);

macro_rules! register_actions {
    (
        $cx:expr;
        $(
            $category:literal $(, $default_ctx:expr)? => {
                $(
                    $action:expr => $label:literal, $desc:literal $(key $key:literal)? $(ctx $ctx:expr)?;
                )*
            }
        )*
    ) => {
        $(
            {
                let default_ctx: Option<&'static str> = register_actions!(@opt $($default_ctx)?);
                $(
                    keybindings_service::register(
                        $action,
                        $label,
                        $desc,
                        $category,
                        register_actions!(@key $($key)?),
                        register_actions!(@ctx default_ctx $(, $ctx)?),
                        $cx,
                    )
                    .expect("default keybinding should be valid");
                )*
            }
        )*
    };
    (@opt) => { None };
    (@opt $ctx:expr) => { $ctx };
    (@key) => { None };
    (@key $key:literal) => { Some($key) };
    (@ctx $default_ctx:ident) => { $default_ctx };
    (@ctx $_default_ctx:ident, $ctx:expr) => { $ctx };
}

pub(crate) fn init(cx: &mut App) {
    const WORKSPACE: Option<&'static str> = Some("Workspace");
    // Input has its own Command+Enter action. Match at the input as well as the
    // workspace so it cannot consume the request shortcuts.
    const WORKSPACE_OR_INPUT: Option<&'static str> = Some("Workspace || (Workspace > Input)");
    // Flow canvas shortcuts apply while the canvas has focus, not while typing
    // in a block's settings.
    const FLOW_CANVAS: Option<&'static str> = Some("FlowCanvas && !Input");

    register_actions! {
        cx;
        "Requests", WORKSPACE => {
            SendRequest => "Send request", "Send the request in the active tab."
                key "secondary-enter" ctx WORKSPACE_OR_INPUT;
            SaveRequest => "Save request", "Save changes to the request in the active tab."
                key "secondary-s" ctx WORKSPACE_OR_INPUT;
            FocusUrl => "Focus URL bar", "Select the URL of the request in the active tab."
                key "secondary-shift-l";
            CopyAsCurl => "Copy as cURL or grpcurl",
                "Copy the request in the active tab as a cURL command, or as a grpcurl command for gRPC."
                key "secondary-shift-c";
        }
        // GPUI folds Shift into punctuation on macOS and Linux (Shift+[ becomes {).
        "Tabs", WORKSPACE => {
            NewTab => "New tab", "Open an empty GET request." key "secondary-t";
            NewGrpcTab => "New gRPC tab", "Open an empty gRPC request." key "secondary-alt-g";
            NewWebSocketTab => "New WebSocket tab", "Open an empty WebSocket request."
                key "secondary-alt-w";
            CloseTab => "Close tab", "Close the active tab." key "secondary-w";
            RenameTab => "Rename tab", "Rename the request in the active tab." key "f2";
            PreviousTab => "Previous tab", "Switch to the previous tab." key "secondary-{";
            NextTab => "Next tab", "Switch to the next tab." key "secondary-}";
            SelectTab1 => "Select tab 1", "Switch to the first tab." key "secondary-1";
            SelectTab2 => "Select tab 2", "Switch to the second tab." key "secondary-2";
            SelectTab3 => "Select tab 3", "Switch to the third tab." key "secondary-3";
            SelectTab4 => "Select tab 4", "Switch to the fourth tab." key "secondary-4";
            SelectTab5 => "Select tab 5", "Switch to the fifth tab." key "secondary-5";
            SelectTab6 => "Select tab 6", "Switch to the sixth tab." key "secondary-6";
            SelectTab7 => "Select tab 7", "Switch to the seventh tab." key "secondary-7";
            SelectTab8 => "Select tab 8", "Switch to the eighth tab." key "secondary-8";
            SelectLastTab => "Select last tab", "Switch to the last tab." key "secondary-9";
        }
        "Workspace" => {
            ToggleLeftSidebar => "Toggle sidebar", "Show or hide the collections sidebar."
                key "secondary-b";
            ToggleCommandPalette => "Command palette",
                "Run a command, or find a request, collection, or environment by name."
                key "secondary-k";
            // Match input contexts too, while preserving response editor search.
            FocusSidebarSearch => "Search collections",
                "Focus the sidebar search when focus is outside the response."
                key "secondary-f" ctx Some("(Workspace || (Workspace > Input)) && !Response");
        }
        "Requests" => {
            OpenCookies => "Open cookies",
                "Show the cookies that requests store and send, and delete them."
                key "secondary-shift-k";
        }
        "Environments", WORKSPACE => {
            OpenEnvironmentSelector => "Open environment selector",
                "Choose the environment that requests use." key "secondary-shift-e";
        }
        "Collections", WORKSPACE => {
            NewCollection => "New collection", "Create a collection and name it in the sidebar."
                key "secondary-shift-n";
            ImportCollection => "Import collection",
                "Import a cURL command, Postman collections and environments, or an OpenAPI specification."
                key "secondary-o";
            OpenCollectionFolder => "Open folder as collection",
                "Show a folder as a collection where it is, such as in a project's Git repository.";
        }
        "Git", WORKSPACE => {
            ToggleGitPanel => "Toggle Git panel",
                "Switch the sidebar between the collections and the Git repositories that hold them."
                key "secondary-shift-g" ctx None;
            GitSync => "Sync with Git",
                "Commit the collections' changes, then pull and push, in every repository.";
            GitCommit => "Commit changes",
                "Open the Git panel to commit the collections' changes.";
            GitPull => "Pull changes",
                "Take the remote's new commits in every repository that holds collections.";
            GitPush => "Push commits",
                "Push the commits not pushed yet in every repository that holds collections.";
        }
        "Flows", WORKSPACE => {
            NewFlow => "New flow", "Create a flow, open it and name it in the sidebar.";
        }
        "Settings" => {
            OpenSettings => "Open settings", "Open application settings." key "secondary-,";
        }
        "Flows", FLOW_CANVAS => {
            tab_ui::DeleteSelection => "Delete flow selection",
                "Delete the selected blocks or connection." key "backspace";
            tab_ui::SelectAllBlocks => "Select all blocks", "Select every block of the flow."
                key "secondary-a";
            tab_ui::CopyBlocks => "Copy blocks",
                "Copy the selected blocks and the connections between them." key "secondary-c";
            tab_ui::PasteBlocks => "Paste blocks", "Paste copied blocks into the flow."
                key "secondary-v";
            tab_ui::DuplicateBlocks => "Duplicate blocks",
                "Copy the selected blocks next to themselves." key "secondary-d";
            tab_ui::UndoFlowEdit => "Undo flow edit", "Undo the last change to the flow."
                key "secondary-z";
            tab_ui::RedoFlowEdit => "Redo flow edit", "Redo the last undone change to the flow."
                key "secondary-shift-z";
            tab_ui::AddBlock => "Add block", "Choose a block to add to the flow." key "a";
            tab_ui::ZoomIn => "Zoom in", "Zoom the flow canvas in." key "secondary-=";
            tab_ui::ZoomOut => "Zoom out", "Zoom the flow canvas out." key "secondary--";
            tab_ui::ZoomToFit => "Show the whole flow", "Zoom the flow canvas to fit every block."
                key "secondary-0";
            tab_ui::ArrangeBlocks => "Arrange blocks",
                "Place the flow's blocks in columns, left to right." key "shift-a";
            tab_ui::StopFlow => "Stop flow", "Stop the running flow." key "secondary-.";
        }
    }

    collections_panel_ui::init(cx);
    settings_ui::init(cx);
}
