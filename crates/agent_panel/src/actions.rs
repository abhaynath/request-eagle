gpui_kit::actions!(
    agent,
    [ToggleAgentPanel, OpenAgentSettings, ChangeModel, NewThread]
);

/// Register the panel's shortcuts.
pub fn init(cx: &mut gpui_kit::App) {
    macro_rules! register_actions {
        ($($action:expr => $label:expr, $keys:expr, $ctx:expr => $desc:expr;)*) => {
            $(
                keybindings_service::register(
                    $action,
                    $label,
                    $desc,
                    "Agent",
                    $keys,
                    Some($ctx),
                    cx,
                )
                .expect("default agent keybinding should be valid");
            )*
        };
    }

    register_actions! {
        ToggleAgentPanel => "Toggle agent panel", Some("secondary-shift-i"), "Workspace"
            => "Show or hide the agent panel.";
        tab_ui::AddToAgent => "Add to agent", Some("secondary-l"), "Workspace"
            => "Cite the selection, or the field with focus, in the agent's message.";
        OpenAgentSettings => "Open agent settings", None, "Workspace"
            => "Choose the coding agents the agent panel runs, and how.";
        ChangeModel => "Change model", Some("secondary-/"), "AgentPanel"
            => "Open the agent's model menu.";
        NewThread => "New thread", Some("ctrl-n"), "AgentComposer"
            => "Start a new thread with the agent from its message box.";
    }
}
