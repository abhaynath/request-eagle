use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use collection::{Collection, SharedSettings};
use environment::{Environment, EnvironmentSession, EnvironmentSessions};
use gpui_kit::{App, Context, Entity, Subscription};
use request::Auth;

use crate::Environments;

/// The session revision and environment file modification times that cached
/// variable lookups compare against.
pub(crate) type VariablesVersion = (u64, Vec<Option<SystemTime>>);

pub(crate) struct VariableScope {
    pub path: Option<PathBuf>,
    pub session: EnvironmentSession,
    pub environments: Option<Entity<Environments>>,
    /// Names that resolve and the session revision they were read at,
    /// shared by every field of the request.
    pub names: Option<(u64, Rc<HashSet<String>>)>,
}

impl VariableScope {
    pub(crate) fn for_path(
        path: Option<PathBuf>,
        sessions: &EnvironmentSessions,
        environments: Option<Entity<Environments>>,
    ) -> Self {
        Self {
            session: sessions.for_path(path.as_deref()),
            path,
            environments,
            names: None,
        }
    }

    pub(crate) fn set_path(
        &mut self,
        path: Option<PathBuf>,
        sessions: &EnvironmentSessions,
        cx: &mut Context<Self>,
    ) {
        self.session = sessions.for_path(path.as_deref());
        self.path = path;
        self.changed(cx);
    }

    /// Notify `scope` whenever the active global environment changes.
    pub(crate) fn observe_environments<T: 'static>(
        scope: &Entity<Self>,
        environments: Option<&Entity<Environments>>,
        cx: &mut Context<T>,
    ) -> Option<Subscription> {
        let scope = scope.clone();

        environments.map(|environments| {
            cx.observe(environments, move |_, _, cx| {
                scope.update(cx, |scope, cx| scope.changed(cx));
            })
        })
    }

    /// The files, session or active environment may have changed.
    pub fn changed(&mut self, cx: &mut Context<Self>) {
        self.names = None;
        cx.notify();
    }

    /// Environment names a reference resolves to. Other tabs of the collection
    /// can change the shared session, so its revision is checked every time.
    pub fn names(&mut self, cx: &App) -> Rc<HashSet<String>> {
        let revision = self.session.revision();
        if let Some((read_at, names)) = &self.names
            && *read_at == revision
        {
            return names.clone();
        }

        // Sending still resolves session values when a file can't be read.
        let names = Rc::new(self.resolved_values(cx).into_keys().collect::<HashSet<_>>());
        self.names = Some((revision, names.clone()));

        names
    }

    /// Reload the collection's variables, so external edits appear on the
    /// next send or completion.
    fn collection_values(&self) -> Result<HashMap<String, String>, String> {
        self.path
            .as_deref()
            .map_or_else(|| Ok(HashMap::new()), read_entries)
    }

    /// Reload the active global environment the same way.
    fn environment_values(&self, cx: &App) -> Result<HashMap<String, String>, String> {
        let active = self
            .environments
            .as_ref()
            .and_then(|environments| environments.read(cx).active_path());

        active
            .as_deref()
            .map_or_else(|| Ok(HashMap::new()), read_entries)
    }

    /// When the collection's and the active environment's files were last
    /// changed. A change made outside the app changes these without
    /// notifying the scope.
    pub fn file_versions(&self, cx: &App) -> Vec<Option<SystemTime>> {
        let active = self
            .environments
            .as_ref()
            .and_then(|environments| environments.read(cx).active_path());

        self.path
            .iter()
            .chain(active.iter())
            .map(|path| {
                std::fs::metadata(path)
                    .and_then(|file| file.modified())
                    .ok()
            })
            .collect()
    }

    /// The session revision and the environment files' modification times.
    pub(crate) fn version(&self, cx: &App) -> VariablesVersion {
        (self.session.revision(), self.file_versions(cx))
    }

    /// The values `{{name}}` resolves to. The active global environment
    /// overrides the collection's variables.
    pub fn values(&self, cx: &App) -> Result<HashMap<String, String>, String> {
        Ok(self
            .session
            .values(self.collection_values()?, self.environment_values(cx)?))
    }

    /// Resolved values, falling back to session values if an environment file
    /// cannot be read.
    pub(crate) fn resolved_values(&self, cx: &App) -> HashMap<String, String> {
        self.values(cx)
            .unwrap_or_else(|_| self.session.values(HashMap::new(), HashMap::new()))
    }

    /// The collection's and the active environment's values as their files
    /// hold them, or why they could not be read.
    pub fn file_values(
        &self,
        cx: &App,
    ) -> (
        HashMap<String, String>,
        HashMap<String, String>,
        Option<String>,
    ) {
        match self
            .collection_values()
            .and_then(|collection| Ok((collection, self.environment_values(cx)?)))
        {
            Ok((collection, environment)) => (collection, environment, None),
            Err(error) => (HashMap::new(), HashMap::new(), Some(error)),
        }
    }

    pub fn request_variables(&self, cx: &App) -> request::RequestVariables {
        let (collection, environment, error) = self.file_values(cx);
        let settings = self.collection_settings();

        request::RequestVariables::with_environment_session(
            collection,
            environment,
            error,
            self.session.clone(),
        )
        .with_collection_auth(
            settings
                .as_ref()
                .map(|settings| settings.auth.clone())
                .unwrap_or_default(),
        )
        .with_collection_scripts(settings.map(|settings| settings.scripts))
    }

    /// The authorization that requests inheriting it send, as saved.
    pub fn collection_auth(&self) -> Auth {
        self.collection_settings()
            .map(|settings| settings.auth)
            .unwrap_or_default()
    }

    /// Reload the collection's scripts and authorization so saved edits
    /// apply to the next send.
    pub(crate) fn collection_settings(&self) -> Result<SharedSettings, String> {
        match self.path.as_deref().and_then(Path::parent) {
            Some(collection) => {
                Collection::load_settings(collection).map_err(|error| error.to_string())
            }
            None => Ok(SharedSettings::default()),
        }
    }
}

pub(crate) fn read_entries(path: &Path) -> Result<HashMap<String, String>, String> {
    Environment::from_file(path)
        .map(|environment| environment.entries)
        .map_err(|error| error.to_string())
}
