// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

mod attributes;
mod blueprint_comments;
mod calloop_errors;
mod checks;
mod clippy_config;
mod comments;
mod copy_catalogs;
mod crate_manifests;
mod device_words;
mod doc_code_blocks;
mod doc_tests;
mod documents;
mod enum_value_lists;
mod error;
mod findings;
mod grammar;
mod identifiers;
mod languages;
mod metadata;
mod modules;
mod names;
mod next_steps;
mod patch;
mod python_place;
mod renderer_test_fixtures;
mod repository_files;
mod rules;
mod safety_comments;
mod shader_comments;
mod test_hooks;
#[cfg(test)]
mod tests;

use checks::{Repository, RuleSet, parse_rust_files};
use clap::Parser;
use error::Error;
use lavashell_error_chain::message_chain;
use metadata::{Workspace, Workspaces, nested_workspace_directories};
use next_steps::next_step;
use repository_files::read_repository_files;
use std::path::Path;
use std::process::ExitCode;

#[derive(Parser)]
struct Selection {
    #[arg(value_enum)]
    rule_sets: Vec<RuleSet>,
}

fn main() -> ExitCode {
    match run(&Selection::parse()) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("{}\n{}", message_chain(&error), next_step(&error));
            ExitCode::FAILURE
        }
    }
}

impl Selection {
    fn rule_sets(&self) -> Vec<RuleSet> {
        if self.rule_sets.is_empty() {
            RuleSet::ALL.to_vec()
        } else {
            self.rule_sets.clone()
        }
    }
}

fn run(selection: &Selection) -> Result<ExitCode, Error> {
    let root_workspace = Workspace::read(Path::new("."))?;
    let root = &root_workspace.workspace_root;
    let files = read_repository_files(root)?;
    let nested_directories = nested_workspace_directories(&files, root)?;
    let workspaces = Workspaces::read(&root_workspace, &nested_directories)?;
    let sources = parse_rust_files(&files)?;
    let repository = Repository {
        files: &files,
        root,
        nested_directories: &nested_directories,
        workspaces: &workspaces,
        sources: &sources,
    };
    let reports = (selection.rule_sets().into_iter())
        .map(|rules| Ok((rules, rules.report(&repository)?)))
        .collect::<Result<Vec<_>, Error>>()?;
    let findings: Vec<_> = reports
        .iter()
        .flat_map(|(_, report)| &report.findings)
        .collect();
    for finding in &findings {
        let path = finding.path.strip_prefix(root).unwrap_or(&finding.path);
        match finding.line {
            Some(line) => println!("{}:{line}: {}", path.display(), finding.rule),
            None => println!("{}: {}", path.display(), finding.rule),
        }
    }
    if !findings.is_empty() {
        return Ok(ExitCode::FAILURE);
    }
    for (rules, report) in &reports {
        println!("Passed {rules} for {} files", report.checked);
    }
    Ok(ExitCode::SUCCESS)
}
