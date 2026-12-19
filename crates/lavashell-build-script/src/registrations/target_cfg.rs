// SPDX-License-Identifier: GPL-3.0-only
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use syn::parse::Parser;
use syn::punctuated::Punctuated;
use syn::{Expr, ExprLit, Lit, Meta, MetaList, Path, Token};

// https://doc.rust-lang.org/reference/conditional-compilation.html
pub(super) enum CfgPredicate {
    Any(Vec<CfgPredicate>),
    All(Vec<CfgPredicate>),
    Not(Box<CfgPredicate>),
    Set(String),
    Equals { name: String, value: String },
}

#[derive(Debug, thiserror::Error)]
pub enum TargetCfgError {
    #[error("the expression is not valid Rust")]
    Parse(#[from] syn::Error),
    #[error("the target is not a cfg(..) expression")]
    NotCfg,
    #[error(
        "the cfg expression holds a predicate other than any, all, not, a name or a name = \"value\""
    )]
    UnsupportedPredicate,
}

pub(super) trait BuildConfiguration {
    fn values(&self, name: &str) -> Option<Vec<String>>;
}

// https://doc.rust-lang.org/cargo/reference/environment-variables.html#environment-variables-cargo-sets-for-build-scripts
pub(super) struct CargoBuildConfiguration;

impl BuildConfiguration for CargoBuildConfiguration {
    fn values(&self, name: &str) -> Option<Vec<String>> {
        crate::cargo::cargo_cfg(name)
    }
}

impl CfgPredicate {
    pub(super) fn of_target(target: &str) -> Result<Self, TargetCfgError> {
        let tokens: TokenStream = syn::parse_str(target)?;
        let predicates = match tokens.into_iter().collect::<Vec<_>>().as_slice() {
            [TokenTree::Ident(cfg), TokenTree::Group(arguments)]
                if cfg == "cfg" && arguments.delimiter() == Delimiter::Parenthesis =>
            {
                Punctuated::<Meta, Token![,]>::parse_terminated.parse2(arguments.stream())?
            }
            _ => return Err(TargetCfgError::NotCfg),
        };
        let predicates = (predicates.into_iter())
            .map(Self::of_meta)
            .collect::<Result<Vec<_>, _>>()?;
        match <[Self; 1]>::try_from(predicates) {
            Ok([predicate]) => Ok(predicate),
            Err(_not_one_predicate) => Err(TargetCfgError::UnsupportedPredicate),
        }
    }

    pub(super) fn holds(&self, built: &impl BuildConfiguration) -> bool {
        match self {
            Self::Any(operands) => operands.iter().any(|operand| operand.holds(built)),
            Self::All(operands) => operands.iter().all(|operand| operand.holds(built)),
            Self::Not(operand) => !operand.holds(built),
            Self::Set(name) => built.values(name).is_some(),
            Self::Equals { name, value } => {
                (built.values(name)).is_some_and(|values| values.contains(value))
            }
        }
    }

    fn of_meta(meta: Meta) -> Result<Self, TargetCfgError> {
        match meta {
            Meta::Path(path) => Ok(Self::Set(name_of(&path)?)),
            Meta::NameValue(pair) => match pair.value {
                Expr::Lit(ExprLit {
                    lit: Lit::Str(value),
                    ..
                }) => Ok(Self::Equals {
                    name: name_of(&pair.path)?,
                    value: value.value(),
                }),
                _ => Err(TargetCfgError::UnsupportedPredicate),
            },
            Meta::List(list) => {
                let operands = operands(&list)?;
                match name_of(&list.path)?.as_str() {
                    "any" => Ok(Self::Any(operands)),
                    "all" => Ok(Self::All(operands)),
                    "not" => match <[Self; 1]>::try_from(operands) {
                        Ok([operand]) => Ok(Self::Not(Box::new(operand))),
                        Err(_not_one_operand) => Err(TargetCfgError::UnsupportedPredicate),
                    },
                    _ => Err(TargetCfgError::UnsupportedPredicate),
                }
            }
        }
    }
}

fn operands(list: &MetaList) -> Result<Vec<CfgPredicate>, TargetCfgError> {
    (list
        .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)?
        .into_iter())
    .map(CfgPredicate::of_meta)
    .collect()
}

fn name_of(path: &Path) -> Result<String, TargetCfgError> {
    (path.get_ident())
        .map(ToString::to_string)
        .filter(|name| name.is_ascii())
        .ok_or(TargetCfgError::UnsupportedPredicate)
}

#[cfg(test)]
mod tests;
