//! The public API: parsed expressions and the variables they see.

use std::sync::Arc;

use indexmap::IndexMap;
use typed_arena::Arena;

use crate::error::Error;
use crate::{ast, evaluator, parser, value};

/// A parsed expression.
#[derive(Clone, Debug)]
pub struct Expression {
    root: Arc<ast::Node>,
}

impl Expression {
    pub fn parse(source: &str) -> Result<Self, Error> {
        parser::parse(source).map(|root| Self {
            root: Arc::new(root),
        })
    }

    /// Evaluate with `input` as the context `$`, and `bindings` as `$name`
    /// variables. An undefined result is `None`.
    pub fn evaluate(
        &self,
        input: Option<&serde_json::Value>,
        bindings: &Bindings,
    ) -> Result<Option<serde_json::Value>, Error> {
        let expressions = Arena::new();
        let evaluation = evaluator::Evaluation::new(&expressions);
        let environment = value::Frame::root();
        for (name, value) in &bindings.values {
            environment.bind(name, value::Value::from_json(value));
        }

        // `$$` is the input.
        let input = input.map_or(value::Value::Undefined, value::Value::from_json);
        environment.bind("$", input.clone());

        let result = evaluation
            .evaluate(&self.root, &value::Value::context(input), &environment)
            .map(|result| result.to_json());

        // Functions assigned at the top level hold the environment in turn.
        environment.clear();
        result
    }
}

/// Variables bound before evaluation, visible as `$name`.
#[derive(Clone, Debug, Default)]
pub struct Bindings {
    values: IndexMap<String, serde_json::Value>,
}

impl Bindings {
    pub fn insert(&mut self, name: impl Into<String>, value: serde_json::Value) {
        self.values.insert(name.into(), value);
    }

    pub fn get(&self, name: &str) -> Option<&serde_json::Value> {
        self.values.get(name)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &serde_json::Value)> {
        self.values
            .iter()
            .map(|(name, value)| (name.as_str(), value))
    }
}

impl FromIterator<(String, serde_json::Value)> for Bindings {
    fn from_iter<T: IntoIterator<Item = (String, serde_json::Value)>>(iter: T) -> Self {
        Self {
            values: iter.into_iter().collect(),
        }
    }
}

/// Parse and evaluate `source`.
pub fn evaluate(
    source: &str,
    input: Option<&serde_json::Value>,
    bindings: &Bindings,
) -> Result<Option<serde_json::Value>, Error> {
    Expression::parse(source)?.evaluate(input, bindings)
}
