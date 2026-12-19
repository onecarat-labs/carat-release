//! A parsed program: the entry module plus every local module it imports.
//! Built by the static analyzer (`carat-analyze`), executed by the VM (`carat-vm`).

use std::collections::BTreeMap;

use crate::ast::Module;

/// One parsed source file.
#[derive(Debug, Clone)]
pub struct ModuleUnit {
    /// Module name: the file stem for imported modules, `"__main__"` for the entry.
    pub name: String,
    /// Label used in diagnostics and tracebacks ('/' separators, as given on the command line).
    pub file: String,
    pub ast: Module,
}

#[derive(Debug, Clone)]
pub struct Program {
    pub entry: ModuleUnit,
    /// Local (non-standard) modules reachable from the entry, keyed by module name.
    pub modules: BTreeMap<String, ModuleUnit>,
}

impl Program {
    pub fn single(file: &str, ast: Module) -> Self {
        Program { entry: ModuleUnit { name: "__main__".to_string(), file: file.to_string(), ast }, modules: BTreeMap::new() }
    }
}
