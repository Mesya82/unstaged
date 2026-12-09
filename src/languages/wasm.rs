use anyhow::{Context, Result, bail, ensure};

pub(super) fn validate_wasm(name: &str, bytes: &[u8]) -> Result<()> {
    use wasmparser::{Encoding, ExternalKind, KnownCustom, Payload, RefType, TypeRef, ValType};

    let grammar = format!("tree_sitter_{name}");
    let mut memory = false;
    let mut table = false;
    let mut relocation = false;
    let mut entry = false;
    let mut types = Vec::new();
    let mut functions = Vec::new();
    let mut imports = 0u32;
    for payload in wasmparser::Parser::new(0).parse_all(bytes) {
        match payload? {
            Payload::Version { encoding, num, .. } => {
                ensure!(
                    encoding == Encoding::Module && num == 1,
                    "expected a core WebAssembly grammar module"
                );
            }
            Payload::TypeSection(section) => {
                types = section
                    .into_iter_err_on_gc_types()
                    .collect::<wasmparser::Result<Vec<_>>>()?;
            }
            Payload::FunctionSection(section) => {
                functions = section
                    .into_iter()
                    .collect::<wasmparser::Result<Vec<_>>>()?;
            }
            Payload::ImportSection(section) => {
                for import in section.into_imports() {
                    let import = import?;
                    ensure!(
                        import.module == "env",
                        "unsupported grammar import namespace {}",
                        import.module
                    );
                    match (import.name, import.ty) {
                        ("memory", TypeRef::Memory(ty))
                            if !memory
                                && !ty.memory64
                                && !ty.shared
                                && ty.page_size_log2.is_none() =>
                        {
                            memory = true
                        }
                        ("__indirect_function_table", TypeRef::Table(ty))
                            if !table
                                && !ty.table64
                                && !ty.shared
                                && ty.element_type == RefType::FUNCREF =>
                        {
                            table = true
                        }
                        ("__stack_pointer", TypeRef::Global(ty))
                            if ty.mutable && ty.content_type == ValType::I32 && !ty.shared => {}
                        ("__memory_base" | "__table_base", TypeRef::Global(ty))
                            if !ty.mutable && ty.content_type == ValType::I32 && !ty.shared => {}
                        // The fixed Tree-sitter runtime resolves functions by name and rejects unknown functions.
                        (_, TypeRef::Func(_)) => {
                            imports = imports.checked_add(1).context("too many grammar imports")?
                        }
                        _ => bail!("unsupported grammar import {}", import.name),
                    }
                }
            }
            Payload::MemorySection(section) if section.count() != 0 => {
                bail!("grammar defined its own memory")
            }
            Payload::TableSection(section) if section.count() != 0 => {
                bail!("grammar defined its own table")
            }
            Payload::StartSection { .. } => bail!("grammar has an automatic start function"),
            Payload::CodeSectionEntry(body) => {
                let mut operators = body.get_operators_reader()?;
                while !operators.eof() {
                    ensure!(
                        !matches!(operators.read()?, wasmparser::Operator::TableGrow { .. }),
                        "grammar grows the runtime function table"
                    );
                }
            }
            Payload::ExportSection(section) => {
                for export in section {
                    let export = export?;
                    let expected = if export.name == grammar && !entry {
                        entry = true;
                        &[ValType::I32][..]
                    } else if matches!(
                        export.name,
                        "__wasm_apply_data_relocs" | "__wasm_call_ctors" | "_initialize"
                    ) {
                        &[]
                    } else {
                        bail!("unsupported grammar export {}", export.name);
                    };
                    let function = export
                        .index
                        .checked_sub(imports)
                        .and_then(|index| functions.get(index as usize))
                        .and_then(|index| types.get(*index as usize));
                    ensure!(
                        export.kind == ExternalKind::Func
                            && function.is_some_and(|ty| {
                                ty.params().is_empty() && ty.results() == expected
                            }),
                        "invalid function signature for grammar export {}",
                        export.name
                    );
                }
            }
            Payload::CustomSection(section) if section.name() == "dylink.0" => {
                ensure!(!relocation, "duplicate grammar relocation section");
                let KnownCustom::Dylink0(section) = section.as_known() else {
                    bail!("invalid grammar relocation section");
                };
                validate_relocation(section)?;
                relocation = true;
            }
            _ => {}
        }
    }
    ensure!(
        memory && table && relocation && entry,
        "incomplete WebAssembly grammar module"
    );
    Ok(())
}

fn validate_relocation(section: wasmparser::Dylink0SectionReader<'_>) -> Result<()> {
    use wasmparser::Dylink0Subsection;

    let mut memory_layout = false;
    for subsection in section {
        match subsection? {
            Dylink0Subsection::MemInfo(info) => {
                ensure!(
                    !memory_layout
                        && info.memory_size <= 64 * 1024 * 1024
                        && info.table_size <= 65_536,
                    "invalid grammar relocation memory or table size"
                );
                memory_layout = true;
            }
            Dylink0Subsection::Needed(libs) | Dylink0Subsection::RuntimePath(libs)
                if !libs.is_empty() =>
            {
                bail!("grammar requests external libraries");
            }
            _ => {}
        }
    }
    ensure!(memory_layout, "grammar has no relocation memory layout");
    Ok(())
}
