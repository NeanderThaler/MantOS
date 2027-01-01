//! Static linker for a small x86-64 ELF64 object and optional ar archives.
//! Allocated sections become page-separated RX, R, and RW load segments.

mod rustc_archive;
mod rustc_eh;

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::process;

const IMAGE_BASE: u64 = 0x40_0000;
const IMAGE_END: u64 = 0x50_0000;
const PAGE_SIZE: u64 = 4096;
const MAX_FILE_SIZE: u64 = 128 * 1024 * 1024;

const ET_REL: u16 = 1;
const ET_EXEC: u16 = 2;
const EM_X86_64: u16 = 62;
const SHT_NULL: u32 = 0;
const SHT_PROGBITS: u32 = 1;
const SHT_SYMTAB: u32 = 2;
const SHT_STRTAB: u32 = 3;
const SHT_RELA: u32 = 4;
const SHT_NOBITS: u32 = 8;
const SHT_REL: u32 = 9;
const SHT_PREINIT_ARRAY: u32 = 16;
const SHT_INIT_ARRAY: u32 = 14;
const SHT_FINI_ARRAY: u32 = 15;
const SHT_X86_64_UNWIND: u32 = 0x7000_0001;
const SHF_WRITE: u64 = 0x1;
const SHF_ALLOC: u64 = 0x2;
const SHF_EXECINSTR: u64 = 0x4;
const SHF_MERGE: u64 = 0x10;
const SHF_STRINGS: u64 = 0x20;
const SHF_GNU_RETAIN: u64 = 0x20_0000;
const SUPPORTED_ALLOC_FLAGS: u64 =
    SHF_WRITE | SHF_ALLOC | SHF_EXECINSTR | SHF_MERGE | SHF_STRINGS | SHF_GNU_RETAIN;
const STB_GLOBAL: u8 = 1;
const STB_WEAK: u8 = 2;
const SHN_UNDEF: u16 = 0;
const SHN_ABS: u16 = 0xfff1;
const SHN_COMMON: u16 = 0xfff2;
const PF_X: u32 = 1;
const PF_W: u32 = 2;
const PF_R: u32 = 4;
const R_X86_64_NONE: u32 = 0;
const R_X86_64_64: u32 = 1;
const R_X86_64_PC32: u32 = 2;
const R_X86_64_PLT32: u32 = 4;
const R_X86_64_GOTPCREL: u32 = 9;
const R_X86_64_32: u32 = 10;
const R_X86_64_32S: u32 = 11;
const R_X86_64_PC64: u32 = 24;

type Result<T> = std::result::Result<T, String>;

#[derive(Clone)]
struct Section {
    name: String,
    name_offset: u32,
    kind: u32,
    flags: u64,
    offset: u64,
    size: u64,
    link: u32,
    info: u32,
    align: u64,
}

struct Symbol {
    binding: u8,
    name: String,
    value: u64,
    shndx: u16,
}

struct Symtab {
    section: usize,
    symbols: Vec<Symbol>,
}

struct Object<'a> {
    bytes: &'a [u8],
    sections: Vec<Section>,
    symtabs: Vec<Symtab>,
}

#[derive(Clone, Copy)]
struct Placement {
    group: usize,
    offset: usize,
    address: u64,
}

struct Group {
    flags: u32,
    base: u64,
    memory: Vec<u8>,
    file_size: usize,
}

fn main() {
    let mut args = env::args_os();
    let _program = args.next();
    let input = args.next();
    let output = args.next();
    if input.is_none() || output.is_none() {
        eprintln!("usage: /bin/ld INPUT OUTPUT [ARCHIVE...]");
        process::exit(2);
    }
    let input = input.expect("checked above");
    let output = output.expect("checked above");
    if let Err(error) = run(Path::new(&input), Path::new(&output), args) {
        eprintln!("ld: {error}");
        process::exit(1);
    }
}

fn run(input: &Path, output: &Path, archives: env::ArgsOs) -> Result<()> {
    let mut remaining = MAX_FILE_SIZE;
    let mut read = |path: &Path| -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        fs::File::open(path)
            .and_then(|file| file.take(remaining + 1).read_to_end(&mut bytes))
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        remaining = remaining
            .checked_sub(bytes.len() as u64)
            .ok_or("combined inputs exceed 128 MiB")?;
        Ok(bytes)
    };
    let bytes = read(input)?;
    let archives = archives
        .map(|path| read(Path::new(&path)))
        .collect::<Result<Vec<_>>>()?;
    write_output(output, &link_objects(&bytes, &archives)?)
}

fn write_output(output: &Path, bytes: &[u8]) -> Result<()> {
    fs::write(output, bytes)
        .map_err(|error| format!("cannot write {}: {error}", output.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(output, fs::Permissions::from_mode(0o755))
            .map_err(|error| format!("cannot make {} executable: {error}", output.display()))?;
    }
    Ok(())
}

type Definitions<'a> = BTreeMap<&'a str, (usize, &'a Symbol)>;

fn exports<'a>(object: &'a Object<'_>) -> impl Iterator<Item = &'a Symbol> {
    object
        .symtabs
        .iter()
        .flat_map(|table| &table.symbols)
        .filter(|symbol| {
            matches!(symbol.binding, STB_GLOBAL | STB_WEAK)
                && symbol.shndx != SHN_UNDEF
                && !symbol.name.is_empty()
        })
}

fn starts<'a>(object: &'a Object<'_>) -> impl Iterator<Item = &'a Symbol> {
    object
        .symtabs
        .iter()
        .flat_map(|table| &table.symbols)
        .filter(|symbol| symbol.name == "_start" && symbol.shndx != SHN_UNDEF)
}

fn resolve<'a>(objects: &'a [Object<'_>]) -> Result<(Vec<usize>, Definitions<'a>)> {
    // Index providers, but only follow relocations in members we actually pull in.
    let mut strong = BTreeMap::new();
    let mut weak = BTreeMap::new();
    for (index, object) in objects.iter().enumerate().skip(1) {
        for symbol in exports(object) {
            let name = symbol.name.as_str();
            if symbol.binding == STB_WEAK {
                weak.entry(name).or_insert(index);
            } else {
                strong
                    .entry(name)
                    .and_modify(|provider| *provider = None)
                    .or_insert(Some(index));
            }
        }
    }
    let mut selected = vec![0];
    let mut included = vec![false; objects.len()];
    included[0] = true;
    if starts(&objects[0]).next().is_none() {
        let entry = strong
            .get("_start")
            .ok_or("no defined _start symbol; provide an entry or a startup archive")?
            .ok_or("ambiguous archive symbol _start")?;
        selected.push(entry);
        included[entry] = true;
    }
    let mut definitions = Definitions::new();
    let mut cursor = 0;
    while cursor < selected.len() {
        let index = selected[cursor];
        cursor += 1;
        let object = &objects[index];
        validate_sections(object)?;
        for symbol in exports(object) {
            let name = symbol.name.as_str();
            if let Some((_, previous)) = definitions.get(name) {
                if symbol.binding == STB_WEAK {
                    continue;
                }
                if previous.binding == STB_GLOBAL {
                    return Err(format!("multiple definitions of symbol {name}"));
                }
            }
            definitions.insert(name, (index, symbol));
        }
        visit_relocations(object, |rel| {
            let symbol = rel.symbol;
            if symbol.shndx != SHN_UNDEF {
                return Ok(());
            }
            let name = symbol.name.as_str();
            // A weak reference alone does not pull an archive member in.
            if symbol.binding == STB_WEAK && !name.is_empty() {
                return Ok(());
            }
            if symbol.binding != STB_GLOBAL || name.is_empty() {
                return Err(format!("undefined symbol {name:?} is not a named global"));
            }
            if matches!(name, "__etext" | "__executable_start" | "__eh_frame") {
                return Ok(());
            }
            let defined = definitions.get(name);
            if matches!(defined, Some((0, symbol)) if symbol.binding == STB_GLOBAL) {
                return Ok(());
            }
            let provider = match strong.get(name) {
                Some(provider) => {
                    provider.ok_or_else(|| format!("ambiguous archive symbol {name}"))?
                }
                None if defined.is_some() => return Ok(()),
                None => *weak
                    .get(name)
                    .ok_or_else(|| format!("undefined symbol {name}"))?,
            };
            if !included[provider] {
                included[provider] = true;
                selected.push(provider);
            }
            Ok(())
        })?;
    }
    Ok((selected, definitions))
}

fn link_objects(bytes: &[u8], archives: &[Vec<u8>]) -> Result<Vec<u8>> {
    let mut objects = vec![parse_object(bytes)?];
    for archive in archives {
        for member in rustc_archive::objects(archive)? {
            objects.push(parse_object(member)?);
        }
    }
    let (selected, definitions) = resolve(&objects)?;
    let runtime = starts(&objects[0]).next().is_none() && definitions.contains_key("main");
    let (mut groups, placements) = layout(&objects, &selected, runtime)?;
    let owner = if starts(&objects[0]).next().is_some() {
        0
    } else {
        definitions["_start"].0
    };
    let entry = entry_point(&objects[owner], &groups, &placements[owner])?;
    apply_relocations(&objects, &selected, &definitions, &placements, &mut groups)?;
    if owner != 0 {
        // The runtime startup code exits instead of returning.
        return assemble(&groups, entry);
    }
    // Like sdk/entry.asm: cld; call _start; mov rdi,rax; xor eax,eax; int 0x80.
    let displacement = i32::try_from(entry as i64 - (IMAGE_BASE as i64 + 6))
        .map_err(|_| "entry is out of range")?;
    let code = &mut groups[0].memory;
    code[..2].copy_from_slice(&[0xfc, 0xe8]);
    code[2..6].copy_from_slice(&displacement.to_le_bytes());
    code[6..13].copy_from_slice(&[0x48, 0x89, 0xc7, 0x31, 0xc0, 0xcd, 0x80]);
    assemble(&groups, IMAGE_BASE)
}

fn parse_object(bytes: &[u8]) -> Result<Object<'_>> {
    if bytes.len() < 64 || bytes.get(..4) != Some(b"\x7fELF") {
        return Err("input is not an ELF64 object".into());
    }
    if bytes[4] != 2 || bytes[5] != 1 || bytes[6] != 1 {
        return Err("input must be little-endian ELF64".into());
    }
    if u16_at(bytes, 16)? != ET_REL || u16_at(bytes, 18)? != EM_X86_64 {
        return Err("input must be an x86-64 relocatable object".into());
    }
    if u32_at(bytes, 20)? != 1 || u16_at(bytes, 52)? != 64 {
        return Err("unsupported ELF header version or size".into());
    }
    if u16_at(bytes, 56)? != 0 {
        return Err("relocatable objects with program headers are unsupported".into());
    }

    let section_offset = u64_at(bytes, 40)?;
    let section_entry_size = u16_at(bytes, 58)? as usize;
    let section_count = u16_at(bytes, 60)? as usize;
    let names_index = u16_at(bytes, 62)? as usize;
    if section_count == 0 || section_entry_size != 64 || names_index >= section_count {
        return Err("unsupported or missing section table".into());
    }
    let table_size = (section_count as u64)
        .checked_mul(64)
        .ok_or_else(|| "section table size overflow".to_string())?;
    let table_end = section_offset
        .checked_add(table_size)
        .ok_or_else(|| "section table offset overflow".to_string())?;
    if table_end > bytes.len() as u64 {
        return Err("truncated section table".into());
    }

    let mut sections = Vec::with_capacity(section_count);
    for index in 0..section_count {
        let at = usize_offset(
            section_offset
                .checked_add((index as u64) * 64)
                .ok_or_else(|| "section offset overflow".to_string())?,
        )?;
        let kind = u32_at(bytes, at + 4)?;
        if (index == 0) != (kind == SHT_NULL) {
            return Err("invalid null section".into());
        }
        if u64_at(bytes, at + 16)? != 0 {
            return Err("relocatable section has a nonzero address".into());
        }
        let offset = u64_at(bytes, at + 24)?;
        let size = u64_at(bytes, at + 32)?;
        if kind == SHT_NOBITS {
            if offset > bytes.len() as u64 {
                return Err("section offset is outside the input".into());
            }
        } else {
            checked_slice(bytes, offset, size)?;
        }
        let align = u64_at(bytes, at + 48)?;
        if align != 0 && !align.is_power_of_two() {
            return Err("section alignment is not a power of two".into());
        }
        let entsize = u64_at(bytes, at + 56)?;
        let entry_size = match kind {
            SHT_SYMTAB | SHT_RELA => 24,
            SHT_REL => 16,
            _ => 0,
        };
        if entry_size != 0 {
            if entsize != entry_size {
                return Err("unsupported symbol or relocation entry size".into());
            }
            if size % entry_size != 0 {
                return Err("partial symbol or relocation entry".into());
            }
        }
        sections.push(Section {
            name: String::new(),
            name_offset: u32_at(bytes, at)?,
            kind,
            flags: u64_at(bytes, at + 8)?,
            offset,
            size,
            link: u32_at(bytes, at + 40)?,
            info: u32_at(bytes, at + 44)?,
            align,
        });
    }

    let names = sections[names_index].clone();
    if names.kind != SHT_STRTAB {
        return Err("section names do not come from a string table".into());
    }
    for section in &mut sections {
        section.name = string_at(bytes, &names, section.name_offset)?;
    }

    let mut symtabs = Vec::new();
    for (index, section) in sections.iter().enumerate() {
        if section.kind != SHT_SYMTAB {
            continue;
        }
        let strings_index = usize::try_from(section.link)
            .map_err(|_| "symbol string table index is too large".to_string())?;
        let strings = sections
            .get(strings_index)
            .ok_or_else(|| "symbol string table is missing".to_string())?;
        if strings.kind != SHT_STRTAB {
            return Err("symbol names do not come from a string table".into());
        }
        let mut symbols = Vec::with_capacity((section.size / 24) as usize);
        for symbol_index in 0..section.size / 24 {
            let at = usize_offset(
                section
                    .offset
                    .checked_add(symbol_index * 24)
                    .ok_or_else(|| "symbol offset overflow".to_string())?,
            )?;
            let name = string_at(bytes, strings, u32_at(bytes, at)?)?;
            let value = u64_at(bytes, at + 8)?;
            let size = u64_at(bytes, at + 16)?;
            let shndx = u16_at(bytes, at + 6)?;
            if shndx != SHN_UNDEF && shndx != SHN_ABS && shndx != SHN_COMMON {
                let section_index = shndx as usize;
                let defined = sections
                    .get(section_index)
                    .ok_or_else(|| format!("symbol {name} has an invalid section index"))?;
                if section_index == 0 || value > defined.size || size > defined.size - value {
                    return Err(format!("symbol {name} lies outside its section"));
                }
            }
            symbols.push(Symbol {
                binding: bytes[at + 4] >> 4,
                name,
                value,
                shndx,
            });
        }
        symtabs.push(Symtab {
            section: index,
            symbols,
        });
    }
    Ok(Object {
        bytes,
        sections,
        symtabs,
    })
}

fn validate_sections(object: &Object) -> Result<()> {
    for section in &object.sections {
        if section.flags & SHF_ALLOC != 0 {
            if section.flags & (SHF_WRITE | SHF_EXECINSTR) == (SHF_WRITE | SHF_EXECINSTR) {
                return Err(format!(
                    "section {} is both writable and executable",
                    section.name
                ));
            }
            if section.flags & !SUPPORTED_ALLOC_FLAGS != 0 {
                return Err(format!("section {} uses unsupported flags", section.name));
            }
            if section.kind == SHT_NOBITS && section.flags & SHF_EXECINSTR != 0 {
                return Err(format!("section {} has executable BSS", section.name));
            }
            match section.kind {
                SHT_PROGBITS | SHT_NOBITS | SHT_X86_64_UNWIND | SHT_PREINIT_ARRAY
                | SHT_INIT_ARRAY | SHT_FINI_ARRAY => {}
                _ => return Err(format!("unsupported allocated section {}", section.name)),
            }
        }
    }
    Ok(())
}

type Placements = Vec<Option<Placement>>;

fn layout(
    objects: &[Object],
    selected: &[usize],
    runtime: bool,
) -> Result<(Vec<Group>, Vec<Placements>)> {
    let mut groups: Vec<Group> = (0..4)
        .map(|index| Group {
            flags: match index {
                0 => PF_R | PF_X,
                1 | 3 => PF_R,
                _ => PF_R | PF_W,
            },
            base: 0,
            memory: Vec::new(),
            file_size: 0,
        })
        .collect();
    let mut placements = vec![Vec::new(); objects.len()];
    for &id in selected {
        placements[id].resize(objects[id].sections.len(), None);
    }
    let mut next = if runtime { 0x1000_0000 } else { IMAGE_BASE };
    let limit = image_limit(next);

    for group_index in 0..4 {
        let indices: Vec<_> = selected
            .iter()
            .flat_map(|&id| {
                objects[id]
                    .sections
                    .iter()
                    .enumerate()
                    .map(move |(index, section)| ((id, index), section))
            })
            .filter(|(_, section)| section.flags & SHF_ALLOC != 0)
            .filter(|(_, section)| {
                let group = if section.name == ".eh_frame"
                    && section.flags & (SHF_WRITE | SHF_EXECINSTR) == 0
                {
                    3
                } else if section.flags & SHF_EXECINSTR != 0 {
                    0
                } else if section.flags & SHF_WRITE != 0 {
                    2
                } else {
                    1
                };
                group == group_index
            })
            .map(|(index, _)| index)
            .collect();
        if indices.is_empty() {
            continue;
        }

        let base = next;
        groups[group_index].base = base;
        let mut cursor = base + if group_index == 0 { 16 } else { 0 };
        let mut file_size = 0u64;
        for &(id, index) in &indices {
            let section = &objects[id].sections[index];
            cursor = align_up(cursor, section.align.max(1))?;
            let offset = cursor
                .checked_sub(base)
                .ok_or_else(|| "section offset overflow".to_string())?;
            let end = cursor
                .checked_add(section.size)
                .ok_or_else(|| "section address overflow".to_string())?;
            if end > limit {
                return Err("linked image exceeds its address range".into());
            }
            if section.kind != SHT_NOBITS && section.size != 0 {
                file_size = file_size.max(
                    offset
                        .checked_add(section.size)
                        .ok_or_else(|| "section file size overflow".to_string())?,
                );
            }
            placements[id][index] = Some(Placement {
                group: group_index,
                offset: usize_offset(offset)?,
                address: cursor,
            });
            cursor = end;
        }

        let memory_size = cursor
            .checked_sub(base)
            .ok_or_else(|| "segment size overflow".to_string())?;
        groups[group_index].memory = vec![0; usize_offset(memory_size)?];
        groups[group_index].file_size = usize_offset(file_size)?;
        for &(id, index) in &indices {
            let section = &objects[id].sections[index];
            if section.kind == SHT_NOBITS {
                continue;
            }
            let placement = placements[id][index].expect("placed section");
            let start = placement.offset;
            let length = usize_offset(section.size)?;
            let end = start
                .checked_add(length)
                .ok_or_else(|| "section copy overflow".to_string())?;
            let source = checked_slice(objects[id].bytes, section.offset, section.size)?;
            groups[group_index]
                .memory
                .get_mut(start..end)
                .ok_or_else(|| "section does not fit its output segment".to_string())?
                .copy_from_slice(source);
        }
        if memory_size != 0 {
            next = align_up(cursor, PAGE_SIZE)?;
        }
    }
    Ok((groups, placements))
}

fn entry_point(object: &Object, groups: &[Group], placements: &[Option<Placement>]) -> Result<u64> {
    let mut entries = starts(object);
    let symbol = entries.next().ok_or("no defined _start symbol")?;
    if entries.next().is_some() {
        return Err("multiple defined _start symbols".into());
    }
    let section_index = symbol.shndx as usize;
    let section = object
        .sections
        .get(section_index)
        .ok_or_else(|| "_start is not in a regular section".to_string())?;
    if section.flags & SHF_EXECINSTR == 0 || symbol.value >= section.size {
        return Err("_start is not inside an executable section".into());
    }
    let placement =
        placements[section_index].ok_or_else(|| "_start is in a discarded section".to_string())?;
    if groups[placement.group].flags & PF_X == 0 {
        return Err("_start is not in an executable segment".into());
    }
    placement
        .address
        .checked_add(symbol.value)
        .ok_or_else(|| "_start address overflow".to_string())
}

struct Relocation<'a> {
    target_index: usize,
    offset: u64,
    kind: u32,
    addend: i64,
    width: usize,
    symbol: &'a Symbol,
}

fn visit_relocations(
    object: &Object,
    mut visit: impl FnMut(Relocation) -> Result<()>,
) -> Result<()> {
    let bytes = object.bytes;
    for relocation in &object.sections {
        if relocation.kind != SHT_RELA && relocation.kind != SHT_REL {
            continue;
        }
        let target_index = relocation.info as usize;
        let target = object
            .sections
            .get(target_index)
            .ok_or_else(|| "relocation target section is missing".to_string())?;
        if target.flags & SHF_ALLOC == 0 {
            continue;
        }
        if relocation.kind == SHT_REL {
            return Err("SHT_REL relocations are unsupported; use RELA".into());
        }
        if relocation.size == 0 {
            continue;
        }
        if target.kind == SHT_NOBITS {
            return Err(format!("relocation targets NOBITS section {}", target.name));
        }
        let table_index = relocation.link as usize;
        let table = object
            .symtabs
            .iter()
            .find(|table| table.section == table_index)
            .ok_or_else(|| "relocation symbol table is missing".to_string())?;

        for index in 0..relocation.size / 24 {
            let at = usize_offset(
                relocation
                    .offset
                    .checked_add(index * 24)
                    .ok_or_else(|| "relocation offset overflow".to_string())?,
            )?;
            let offset = u64_at(bytes, at)?;
            let info = u64_at(bytes, at + 8)?;
            let addend = i64_at(bytes, at + 16)?;
            let kind = info as u32;
            let symbol_index = (info >> 32) as usize;
            if kind == R_X86_64_NONE {
                continue;
            }
            let width: usize = match kind {
                R_X86_64_32 | R_X86_64_32S => 4,
                R_X86_64_PC32 | R_X86_64_PLT32 | R_X86_64_GOTPCREL => 4,
                R_X86_64_64 | R_X86_64_PC64 => 8,
                _ => return Err(format!("unsupported x86-64 relocation type {kind}")),
            };
            let relocation_end = offset
                .checked_add(width as u64)
                .ok_or_else(|| "relocation offset overflow".to_string())?;
            if relocation_end > target.size {
                return Err(format!(
                    "relocation at {offset:#x} lies outside section {}",
                    target.name
                ));
            }
            let symbol = table
                .symbols
                .get(symbol_index)
                .ok_or_else(|| "relocation symbol index is out of range".to_string())?;
            visit(Relocation {
                target_index,
                offset,
                kind,
                addend,
                width,
                symbol,
            })?;
        }
    }
    Ok(())
}

fn got_base(groups: &[Group]) -> Result<u64> {
    let (last_end, reserve) = {
        let last = groups
            .iter()
            .filter(|g| !g.memory.is_empty())
            .last()
            .ok_or("no segments")?;
        let frame = &groups[3];
        let reserve = if frame.memory.is_empty() {
            0
        } else {
            rustc_eh::header_size(&frame.memory)? as u64
        };
        (
            last.base
                .checked_add(last.memory.len() as u64)
                .ok_or("segment address overflow")?,
            reserve,
        )
    };
    align_up(last_end + reserve, PAGE_SIZE)
}

fn apply_relocations(
    objects: &[Object],
    selected: &[usize],
    definitions: &Definitions,
    placements: &[Placements],
    groups: &mut Vec<Group>,
) -> Result<()> {
    // Place the read-only GOT after all existing segments so their addresses stay fixed.
    let base = got_base(groups)?;
    let limit = image_limit(groups[0].base);
    let mut got = Vec::new();
    let mut slots = BTreeMap::new();
    for &id in selected {
        visit_relocations(&objects[id], |rel| {
            let Relocation {
                target_index,
                offset,
                kind,
                addend,
                width,
                symbol,
            } = rel;
            let placement =
                placements[id][target_index].ok_or("relocation target was discarded")?;
            let (owner, symbol) = if symbol.binding == STB_WEAK || symbol.shndx == SHN_UNDEF {
                definitions
                    .get(symbol.name.as_str())
                    .copied()
                    .unwrap_or((id, symbol))
            } else {
                (id, symbol)
            };
            let symbol_address = match (symbol.shndx, symbol.name.as_str()) {
                (SHN_UNDEF, "__executable_start") => groups[0].base,
                (SHN_UNDEF, "__etext") => groups[0].base + groups[0].memory.len() as u64,
                (SHN_UNDEF, "__eh_frame") if !groups[3].memory.is_empty() => groups[3].base,
                _ => symbol_address(symbol, &objects[owner], &placements[owner])?,
            };
            let place = placement
                .address
                .checked_add(offset)
                .ok_or_else(|| "relocation address overflow".to_string())?;
            let address = if kind == R_X86_64_GOTPCREL {
                let slot = slots.entry(symbol_address).or_insert_with(|| {
                    let address = base + got.len() as u64;
                    got.extend_from_slice(&symbol_address.to_le_bytes());
                    address
                });
                if *slot + 8 > limit {
                    return Err("GOT exceeds the image range".into());
                }
                *slot
            } else {
                symbol_address
            };
            let value = address as i128 + addend as i128;
            let relative = value - place as i128;
            let start = placement
                .offset
                .checked_add(usize_offset(offset)?)
                .ok_or_else(|| "relocation output offset overflow".to_string())?;
            let end = start
                .checked_add(width)
                .ok_or_else(|| "relocation output size overflow".to_string())?;
            let output = groups[placement.group]
                .memory
                .get_mut(start..end)
                .ok_or_else(|| "relocation lies outside its output segment".to_string())?;
            match kind {
                R_X86_64_64 => {
                    let value = u64::try_from(value).map_err(|_| {
                        format!(
                            "absolute relocation for {} does not fit in 64 bits",
                            symbol.name
                        )
                    })?;
                    output.copy_from_slice(&value.to_le_bytes());
                }
                R_X86_64_32 => {
                    let value = u32::try_from(value).map_err(|_| {
                        format!(
                            "absolute relocation for {} does not fit in unsigned 32 bits",
                            symbol.name
                        )
                    })?;
                    output.copy_from_slice(&value.to_le_bytes());
                }
                R_X86_64_32S => {
                    let value = i32::try_from(value).map_err(|_| {
                        format!(
                            "absolute relocation for {} does not fit in signed 32 bits",
                            symbol.name
                        )
                    })?;
                    output.copy_from_slice(&value.to_le_bytes());
                }
                R_X86_64_PC32 | R_X86_64_PLT32 | R_X86_64_GOTPCREL => {
                    let value = i32::try_from(relative).map_err(|_| {
                        format!(
                            "PC-relative relocation for {} does not fit in 32 bits",
                            symbol.name
                        )
                    })?;
                    output.copy_from_slice(&value.to_le_bytes());
                }
                R_X86_64_PC64 => {
                    let value = i64::try_from(relative).map_err(|_| {
                        format!(
                            "PC-relative relocation for {} does not fit in 64 bits",
                            symbol.name
                        )
                    })?;
                    output.copy_from_slice(&value.to_le_bytes());
                }
                _ => unreachable!("relocation width was checked above"),
            }
            Ok(())
        })?;
    }
    if !got.is_empty() {
        groups.push(Group {
            flags: PF_R,
            base,
            file_size: got.len(),
            memory: got,
        });
    }
    Ok(())
}

fn symbol_address(
    symbol: &Symbol,
    object: &Object,
    placements: &[Option<Placement>],
) -> Result<u64> {
    match symbol.shndx {
        SHN_UNDEF if symbol.binding == STB_WEAK => Ok(0),
        SHN_UNDEF => Err(format!("undefined symbol {}", symbol.name)),
        SHN_ABS => Ok(symbol.value),
        SHN_COMMON => Err(format!("common symbol {} is unsupported", symbol.name)),
        index => {
            let section = object
                .sections
                .get(index as usize)
                .ok_or_else(|| format!("symbol {} has an invalid section", symbol.name))?;
            if section.flags & SHF_ALLOC == 0 {
                return Err(format!("symbol {} is in a discarded section", symbol.name));
            }
            if section.size == 0 {
                return Err(format!("symbol {} is in an empty section", symbol.name));
            }
            let placement = placements[index as usize]
                .ok_or_else(|| format!("symbol {} was discarded", symbol.name))?;
            placement
                .address
                .checked_add(symbol.value)
                .ok_or_else(|| format!("symbol {} address overflow", symbol.name))
        }
    }
}

fn image_limit(base: u64) -> u64 {
    if base == IMAGE_BASE {
        IMAGE_END
    } else {
        0x1800_0000
    }
}

fn assemble(groups: &[Group], entry: u64) -> Result<Vec<u8>> {
    let active: Vec<usize> = groups
        .iter()
        .enumerate()
        .filter(|(_, group)| !group.memory.is_empty())
        .map(|(index, _)| index)
        .collect();
    if active.is_empty() || active.len() > 8 {
        return Err("linked image has no loadable segments".into());
    }
    let frame = &groups[3];
    let eh = if frame.memory.is_empty() {
        Vec::new()
    } else {
        rustc_eh::header(
            &frame.memory,
            frame.base,
            frame.base + frame.file_size as u64,
        )?
    };
    let count = active.len() + usize::from(!eh.is_empty());
    let header_size = 64 + 56 * count;
    let mut output = vec![0; header_size];
    let mut offsets = vec![0; groups.len()];
    for &index in &active {
        let group = &groups[index];
        let offset = align_up(output.len() as u64, PAGE_SIZE)?;
        if offset > MAX_FILE_SIZE {
            return Err("linked file exceeds 128 MiB".into());
        }
        output.resize(usize_offset(offset)?, 0);
        output.extend_from_slice(&group.memory[..group.file_size]);
        if index == 3 {
            let end = group.base + group.file_size as u64 + eh.len() as u64;
            if end > image_limit(groups[0].base) || groups.get(4).is_some_and(|got| end > got.base)
            {
                return Err("unwind header exceeds segment bounds".into());
            }
            output.extend_from_slice(&eh);
        }
        offsets[index] = offset;
    }
    if output.len() as u64 > MAX_FILE_SIZE {
        return Err("linked file exceeds 128 MiB".into());
    }

    output[..4].copy_from_slice(b"\x7fELF");
    output[4] = 2;
    output[5] = 1;
    output[6] = 1;
    put_u16(&mut output, 16, ET_EXEC);
    put_u16(&mut output, 18, EM_X86_64);
    put_u32(&mut output, 20, 1);
    put_u64(&mut output, 24, entry);
    put_u64(&mut output, 32, 64);
    put_u16(&mut output, 52, 64);
    put_u16(&mut output, 54, 56);
    put_u16(&mut output, 56, count as u16);
    put_u16(&mut output, 58, 64);

    for (number, &index) in active.iter().enumerate() {
        let group = &groups[index];
        let at = 64 + number * 56;
        put_u32(&mut output, at, 1);
        put_u32(&mut output, at + 4, group.flags);
        put_u64(&mut output, at + 8, offsets[index]);
        put_u64(&mut output, at + 16, group.base);
        put_u64(&mut output, at + 24, group.base);
        let extra = if index == 3 { eh.len() } else { 0 };
        put_u64(&mut output, at + 32, (group.file_size + extra) as u64);
        put_u64(&mut output, at + 40, (group.memory.len() + extra) as u64);
        put_u64(&mut output, at + 48, PAGE_SIZE);
    }
    if !eh.is_empty() {
        let at = 64 + 56 * active.len();
        let delta = frame.file_size as u64;
        put_u32(&mut output, at, 0x6474e550);
        put_u32(&mut output, at + 4, PF_R);
        put_u64(&mut output, at + 8, offsets[3] + delta);
        put_u64(&mut output, at + 16, frame.base + delta);
        put_u64(&mut output, at + 24, frame.base + delta);
        put_u64(&mut output, at + 32, eh.len() as u64);
        put_u64(&mut output, at + 40, eh.len() as u64);
        put_u64(&mut output, at + 48, 4);
    }
    Ok(output)
}

fn string_at(bytes: &[u8], table: &Section, offset: u32) -> Result<String> {
    if table.size == 0 || offset as u64 >= table.size {
        return Err("string offset is outside its table".into());
    }
    let string = checked_slice(bytes, table.offset, table.size)?;
    let relative = offset as usize;
    let tail = &string[relative..];
    let length = tail
        .iter()
        .position(|byte| *byte == 0)
        .ok_or_else(|| "unterminated ELF string".to_string())?;
    std::str::from_utf8(&tail[..length])
        .map(str::to_owned)
        .map_err(|_| "ELF string is not UTF-8".into())
}

fn checked_slice(bytes: &[u8], offset: u64, size: u64) -> Result<&[u8]> {
    let end = offset
        .checked_add(size)
        .ok_or_else(|| "ELF range overflow".to_string())?;
    if end > bytes.len() as u64 {
        return Err("truncated ELF data".into());
    }
    let start = usize_offset(offset)?;
    let length = usize_offset(size)?;
    let end = start
        .checked_add(length)
        .ok_or_else(|| "ELF range overflow".to_string())?;
    bytes
        .get(start..end)
        .ok_or_else(|| "truncated ELF data".to_string())
}

fn align_up(value: u64, alignment: u64) -> Result<u64> {
    if alignment == 0 {
        return Ok(value);
    }
    value
        .checked_add(alignment - 1)
        .map(|value| value & !(alignment - 1))
        .ok_or_else(|| "alignment overflow".into())
}

fn usize_offset(value: u64) -> Result<usize> {
    usize::try_from(value).map_err(|_| "ELF value does not fit in memory".into())
}

fn take<const N: usize>(bytes: &[u8], offset: usize) -> Result<[u8; N]> {
    let end = offset
        .checked_add(N)
        .ok_or_else(|| "ELF read overflow".to_string())?;
    let source = bytes
        .get(offset..end)
        .ok_or_else(|| "truncated ELF data".to_string())?;
    let mut result = [0; N];
    result.copy_from_slice(source);
    Ok(result)
}

fn u16_at(bytes: &[u8], offset: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(take(bytes, offset)?))
}

fn u32_at(bytes: &[u8], offset: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(take(bytes, offset)?))
}

fn u64_at(bytes: &[u8], offset: usize) -> Result<u64> {
    Ok(u64::from_le_bytes(take(bytes, offset)?))
}

fn i64_at(bytes: &[u8], offset: usize) -> Result<i64> {
    Ok(i64::from_le_bytes(take(bytes, offset)?))
}

fn put_u16(output: &mut [u8], offset: usize, value: u16) {
    output[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(output: &mut [u8], offset: usize, value: u32) {
    output[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(output: &mut [u8], offset: usize, value: u64) {
    output[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(bytes: &[u8]) -> Result<Vec<u8>> {
        link_objects(bytes, &[])
    }

    struct TestSection {
        name: &'static str,
        kind: u32,
        flags: u64,
        data: Vec<u8>,
        size: u64,
        align: u64,
        link: u32,
        info: u32,
        entsize: u64,
    }

    fn section(
        name: &'static str,
        kind: u32,
        flags: u64,
        data: Vec<u8>,
        align: u64,
        link: u32,
        info: u32,
        entsize: u64,
    ) -> TestSection {
        let size = data.len() as u64;
        TestSection {
            name,
            kind,
            flags,
            data,
            size,
            align,
            link,
            info,
            entsize,
        }
    }

    fn relocation(offset: u64, symbol: u32, kind: u32, addend: i64) -> Vec<u8> {
        let mut bytes = vec![0; 24];
        put_u64(&mut bytes, 0, offset);
        put_u64(&mut bytes, 8, ((symbol as u64) << 32) | kind as u64);
        put_u64(&mut bytes, 16, addend as u64);
        bytes
    }

    fn symbol(name: u32, value: u64, shndx: u16) -> Vec<u8> {
        let mut bytes = vec![0; 24];
        put_u32(&mut bytes, 0, name);
        put_u16(&mut bytes, 6, shndx);
        put_u64(&mut bytes, 8, value);
        bytes
    }

    fn test_object_with_text_flags(text_flags: u64) -> Vec<u8> {
        let mut text_relocation = relocation(1, 2, R_X86_64_PC32, 0);
        text_relocation.extend_from_slice(&relocation(0, 0, R_X86_64_NONE, 0));
        let mut symbols = vec![0; 24];
        symbols.extend(symbol(1, 0, 1));
        symbols.extend(symbol(8, 0, 2));
        symbols.extend(symbol(16, 0, 4));
        let sections = vec![
            section(
                ".text",
                SHT_PROGBITS,
                text_flags,
                vec![0xe8, 0, 0, 0, 0, 0xc3, 0x90, 0x90],
                1,
                0,
                0,
                0,
            ),
            section(
                ".rodata",
                SHT_PROGBITS,
                SHF_ALLOC,
                vec![1, 2, 3, 4],
                1,
                0,
                0,
                0,
            ),
            section(
                ".data",
                SHT_PROGBITS,
                SHF_ALLOC | SHF_WRITE,
                vec![5, 6, 7, 8],
                1,
                0,
                0,
                0,
            ),
            TestSection {
                name: ".bss",
                kind: SHT_NOBITS,
                flags: SHF_ALLOC | SHF_WRITE,
                data: Vec::new(),
                size: 8,
                align: 1,
                link: 0,
                info: 0,
                entsize: 0,
            },
            section(".rela.text", SHT_RELA, 0, text_relocation, 8, 7, 1, 24),
            section(
                ".rela.data",
                SHT_RELA,
                0,
                relocation(0, 1, R_X86_64_PLT32, 0),
                8,
                7,
                3,
                24,
            ),
            section(".symtab", SHT_SYMTAB, 0, symbols, 8, 8, 1, 24),
            section(
                ".strtab",
                SHT_STRTAB,
                0,
                b"\0_start\0message\0bss\0".to_vec(),
                1,
                0,
                0,
                0,
            ),
            section(".debug_info", SHT_PROGBITS, 0, vec![0xde, 0xad], 1, 0, 0, 0),
        ];
        build_object(sections)
    }

    fn test_object() -> Vec<u8> {
        test_object_with_text_flags(SHF_ALLOC | SHF_EXECINSTR)
    }

    fn build_object(sections: Vec<TestSection>) -> Vec<u8> {
        let mut names = vec![0];
        let mut name_offsets = Vec::new();
        for section in &sections {
            name_offsets.push(names.len() as u32);
            names.extend_from_slice(section.name.as_bytes());
            names.push(0);
        }
        let shstr_name = names.len() as u32;
        names.extend_from_slice(b".shstrtab\0");
        let shstr = section(".shstrtab", SHT_STRTAB, 0, names, 1, 0, 0, 0);
        let mut all = vec![section("", SHT_NULL, 0, Vec::new(), 0, 0, 0, 0)];
        all.extend(sections);
        all.push(shstr);
        let count = all.len();
        let shstr_index = count - 1;
        let mut offsets = vec![0; count];
        let mut cursor = 64u64;
        for (index, item) in all.iter().enumerate().skip(1) {
            cursor = align_up(cursor, item.align.max(1)).unwrap();
            offsets[index] = cursor;
            if item.kind != SHT_NOBITS {
                cursor += item.data.len() as u64;
            }
        }
        let section_offset = align_up(cursor, 8).unwrap();
        let mut bytes = vec![0; usize_offset(section_offset + count as u64 * 64).unwrap()];
        bytes[..4].copy_from_slice(b"\x7fELF");
        bytes[4] = 2;
        bytes[5] = 1;
        bytes[6] = 1;
        put_u16(&mut bytes, 16, ET_REL);
        put_u16(&mut bytes, 18, EM_X86_64);
        put_u32(&mut bytes, 20, 1);
        put_u64(&mut bytes, 40, section_offset);
        put_u16(&mut bytes, 52, 64);
        put_u16(&mut bytes, 58, 64);
        put_u16(&mut bytes, 60, count as u16);
        put_u16(&mut bytes, 62, shstr_index as u16);
        for (index, item) in all.iter().enumerate().skip(1) {
            if item.kind != SHT_NOBITS {
                let start = offsets[index] as usize;
                bytes[start..start + item.data.len()].copy_from_slice(&item.data);
            }
            let at = (section_offset as usize) + index * 64;
            let name = if index == shstr_index {
                shstr_name
            } else {
                name_offsets[index - 1]
            };
            put_u32(&mut bytes, at, name);
            put_u32(&mut bytes, at + 4, item.kind);
            put_u64(&mut bytes, at + 8, item.flags);
            put_u64(&mut bytes, at + 24, offsets[index]);
            put_u64(&mut bytes, at + 32, item.size);
            put_u32(&mut bytes, at + 40, item.link);
            put_u32(&mut bytes, at + 44, item.info);
            put_u64(&mut bytes, at + 48, item.align);
            put_u64(&mut bytes, at + 56, item.entsize);
        }
        bytes
    }

    fn segment(file: &[u8], index: usize) -> (u64, u64, u64, u64, u32) {
        let at = 64 + index * 56;
        (
            u64_at(file, at + 8).unwrap(),
            u64_at(file, at + 16).unwrap(),
            u64_at(file, at + 32).unwrap(),
            u64_at(file, at + 40).unwrap(),
            u32_at(file, at + 4).unwrap(),
        )
    }

    // Export the text symbol, call another object, and keep the data relocation local.
    fn caller(export: &str, import: &str) -> Vec<u8> {
        let mut bytes = test_object();
        let object = parse_object(&bytes).unwrap();
        let names = object.sections[8].offset as usize;
        let symbols = object.sections[7].offset as usize;
        let data_rela = object.sections[6].offset as usize;
        bytes[names + 1..names + 16].fill(0);
        bytes[names + 1..names + 1 + export.len()].copy_from_slice(export.as_bytes());
        bytes[names + 8..names + 8 + import.len()].copy_from_slice(import.as_bytes());
        bytes[symbols + 24 + 4] = STB_GLOBAL << 4;
        bytes[symbols + 48 + 4] = STB_GLOBAL << 4;
        put_u16(&mut bytes, symbols + 48 + 6, SHN_UNDEF);
        put_u32(&mut bytes, data_rela + 12, 3);
        bytes
    }

    fn archive(members: &[Vec<u8>]) -> Vec<u8> {
        let mut bytes = b"!<arch>\n".to_vec();
        for member in members {
            let header = format!("{:<48}{:<10}`\n", "part.o/", member.len());
            bytes.extend_from_slice(header.as_bytes());
            bytes.extend_from_slice(member);
            if member.len() % 2 != 0 {
                bytes.push(b'\n');
            }
        }
        bytes
    }

    #[test]
    fn follows_archive_cycles_once_and_keeps_same_named_locals_separate() {
        let root = caller("_start", "first");
        let early = archive(&[caller("second", "_start"), caller("unused", "missing")]);
        let late = archive(&[caller("first", "second")]);
        let file = link_objects(&root, &[early, late]).unwrap();
        let (text, _, size, _, _) = segment(&file, 0);
        assert_eq!(size, 16 + 3 * 8);
        let data = segment(&file, 2).0 as usize;
        for (index, displacement) in [7_i32, 7, -17].into_iter().enumerate() {
            assert_eq!(
                u32_at(&file, text as usize + 17 + index * 8).unwrap() as i32,
                displacement
            );
            assert_eq!(u32_at(&file, data + index * 12).unwrap(), 4);
        }
    }

    #[test]
    fn rejects_missing_ambiguous_and_out_of_bounds_member_references() {
        let root = caller("_start", "first");
        let first = caller("first", "bss");
        let lib = archive(&[first.clone()]);
        assert_eq!(
            link_objects(&root, &[lib.clone()]).unwrap_err(),
            "undefined symbol bss"
        );
        assert_eq!(
            link_objects(&root, &[lib.clone(), lib]).unwrap_err(),
            "ambiguous archive symbol first"
        );
        let mut bad = first;
        let offset = parse_object(&bad).unwrap().sections[5].offset as usize;
        put_u64(&mut bad, offset, 5);
        assert!(link_objects(&root, &[archive(&[bad])])
            .unwrap_err()
            .contains("outside section .text"));
    }

    #[test]
    fn links_pc_relative_symbols_and_separates_permissions() {
        let file = link(&test_object()).unwrap();
        assert_eq!(u16_at(&file, 16).unwrap(), ET_EXEC);
        assert_eq!(u64_at(&file, 24).unwrap(), IMAGE_BASE);
        assert_eq!(u16_at(&file, 56).unwrap(), 3);
        let (text_offset, text_address, _, _, text_flags) = segment(&file, 0);
        let (_, ro_address, _, _, ro_flags) = segment(&file, 1);
        let (data_offset, data_address, data_file_size, data_memory_size, data_flags) =
            segment(&file, 2);
        assert_eq!(
            (text_address, ro_address, data_address),
            (0x400000, 0x401000, 0x402000)
        );
        assert_eq!(
            (text_flags, ro_flags, data_flags),
            (PF_R | PF_X, PF_R, PF_R | PF_W)
        );
        assert_eq!((data_file_size, data_memory_size), (4, 12));
        let text = text_offset as usize + 16;
        let text_address = text_address + 16;
        let data = data_offset as usize;
        let call = i32::from_le_bytes(file[text + 1..text + 5].try_into().unwrap());
        assert_eq!(call as i64, ro_address as i64 - (text_address as i64 + 1));
        let data_call = i32::from_le_bytes(file[data..data + 4].try_into().unwrap());
        assert_eq!(data_call as i64, text_address as i64 - data_address as i64);
        assert!(!file.windows(10).any(|window| window == b".debug_info"));
    }

    #[test]
    fn emits_a_gnu_eh_frame_header_for_the_read_only_frame_segment() {
        let mut groups: Vec<Group> = (0..4)
            .map(|_| Group {
                flags: PF_R,
                base: 0,
                memory: Vec::new(),
                file_size: 0,
            })
            .collect();
        groups[0].base = IMAGE_BASE;
        groups[0].memory = vec![0xc3];
        groups[0].file_size = 1;
        groups[3].base = 0x401000;
        groups[3].memory = b"\x10\0\0\0\0\0\0\0\x01zR\0\x01\x78\x10\x01\x1b\0\0\0".to_vec();
        groups[3].file_size = groups[3].memory.len();

        let file = assemble(&groups, IMAGE_BASE).unwrap();
        assert_eq!(u16_at(&file, 56).unwrap(), 3);
        let header = 64 + 2 * 56;
        assert_eq!(u32_at(&file, header).unwrap(), 0x6474e550);
        assert_eq!(u32_at(&file, header + 4).unwrap(), PF_R);
        assert_eq!(u64_at(&file, header + 8).unwrap(), 8192 + 20);
        assert_eq!(u64_at(&file, header + 16).unwrap(), 0x401000 + 20);
        assert_eq!(u64_at(&file, header + 32).unwrap(), 12);
        let offset = u64_at(&file, header + 8).unwrap() as usize;
        assert_eq!(&file[offset..offset + 4], &[1, 0x1b, 3, 0x3b]);
        assert_eq!(u32_at(&file, offset + 8).unwrap(), 0);
    }

    #[test]
    fn got_base_accounts_for_the_unwind_header_once() {
        let mut groups: Vec<Group> = (0..4)
            .map(|_| Group {
                flags: PF_R,
                base: 0,
                memory: Vec::new(),
                file_size: 0,
            })
            .collect();
        groups[2].base = 0x402000;
        groups[2].memory = vec![0; PAGE_SIZE as usize];
        groups[3].base = 0x403000;
        let mut frame = b"\x10\0\0\0\0\0\0\0\x01zR\0\x01\x78\x10\x01\x1b\0\0\0".to_vec();
        frame.extend(16i32.to_le_bytes());
        frame.extend(24i32.to_le_bytes());
        // This makes full-header evaluation fail before relocation, but size parsing succeeds.
        frame.extend(i32::MIN.to_le_bytes());
        frame.extend(8i32.to_le_bytes());
        frame.resize(0x2000, 0);
        groups[3].memory = frame;
        groups[3].file_size = 40;

        assert!(rustc_eh::header(
            &groups[3].memory,
            groups[3].base,
            groups[3].base + groups[3].file_size as u64
        )
        .is_err());
        assert_eq!(got_base(&groups).unwrap(), 0x406000);
    }

    #[test]
    fn rejects_undefined_symbols_and_unsupported_relocations() {
        let mut undefined = test_object();
        let object = parse_object(&undefined).unwrap();
        let rela = object
            .sections
            .iter()
            .find(|s| s.name == ".rela.text")
            .unwrap();
        put_u64(
            &mut undefined,
            rela.offset as usize + 8,
            R_X86_64_PC32 as u64,
        );
        assert!(link(&undefined).unwrap_err().contains("undefined symbol"));

        let mut unsupported = test_object();
        let object = parse_object(&unsupported).unwrap();
        let rela = object
            .sections
            .iter()
            .find(|s| s.name == ".rela.text")
            .unwrap();
        put_u32(&mut unsupported, rela.offset as usize + 8, 3);
        assert!(link(&unsupported).unwrap_err().contains("unsupported"));
    }

    #[test]
    fn rejects_truncation_and_writable_executable_sections() {
        let input = test_object();
        assert!(link(&input[..100]).is_err());
        let bad = test_object_with_text_flags(SHF_ALLOC | SHF_WRITE | SHF_EXECINSTR);
        assert!(link(&bad).unwrap_err().contains("writable and executable"));
    }

    #[test]
    fn gotpcrel_points_to_a_read_only_slot_with_the_symbol_address() {
        let mut input = test_object();
        let object = parse_object(&input).unwrap();
        let section = object
            .sections
            .iter()
            .find(|s| s.name == ".rela.text")
            .unwrap();
        put_u32(&mut input, section.offset as usize + 8, R_X86_64_GOTPCREL);
        let file = link(&input).unwrap();
        let (text, addr, _, _, _) = segment(&file, 0);
        let (offset, slot, size, _, flags) = segment(&file, 3);
        assert_eq!((size, flags), (8, PF_R));
        assert_eq!(u64_at(&file, offset as usize).unwrap(), segment(&file, 1).1);
        assert_eq!(
            addr + 17 + u32_at(&file, text as usize + 17).unwrap() as u64,
            slot
        );
    }

    #[test]
    fn supports_pc64_relocations() {
        let mut input = test_object();
        let object = parse_object(&input).unwrap();
        let rela = object
            .sections
            .iter()
            .find(|section| section.name == ".rela.text")
            .unwrap();
        let at = rela.offset as usize;
        put_u64(&mut input, at, 0);
        put_u64(&mut input, at + 8, ((2_u64) << 32) | R_X86_64_PC64 as u64);
        let file = link(&input).unwrap();
        let text_offset = segment(&file, 0).0 as usize + 16;
        let value = i64::from_le_bytes(file[text_offset..text_offset + 8].try_into().unwrap());
        assert_eq!(value, PAGE_SIZE as i64 - 16);
    }

    fn absolute(kind: u32, address: u64, addend: i64, offset: u64) -> Result<Vec<u8>> {
        let mut input = test_object();
        let object = parse_object(&input).unwrap();
        let rela = object.sections[5].offset as usize;
        let message = object.sections[7].offset as usize + 2 * 24;
        input[message..message + 24].copy_from_slice(&symbol(8, address, SHN_ABS));
        input[rela..rela + 24].copy_from_slice(&relocation(offset, 2, kind, addend));
        let file = link(&input)?;
        let start = segment(&file, 0).0 as usize + 16;
        Ok(file[start..start + 8].to_vec())
    }

    #[test]
    fn absolute64_checks_the_full_sum_and_field_width() {
        let bytes = absolute(R_X86_64_64, u64::MAX, -1, 0).unwrap();
        assert_eq!(bytes, (u64::MAX - 1).to_le_bytes());
        assert!(absolute(R_X86_64_64, u64::MAX, 1, 0).is_err());
        assert!(absolute(R_X86_64_64, 0, -1, 0).is_err());
        assert!(absolute(R_X86_64_64, 0, 0, 1)
            .unwrap_err()
            .contains("outside section"));
    }

    #[test]
    fn absolute32_checks_signed_and_unsigned_limits_after_addition() {
        let bytes = absolute(R_X86_64_32, 1 << 32, -1, 4).unwrap();
        assert_eq!(bytes, [0xe8, 0, 0, 0, 0xff, 0xff, 0xff, 0xff]);
        assert!(absolute(R_X86_64_32, u32::MAX as u64, 1, 4).is_err());
        assert!(absolute(R_X86_64_32, 0, -1, 4).is_err());

        for limit in [i32::MIN, i32::MAX] {
            let bytes = absolute(R_X86_64_32S, 1, limit as i64 - 1, 4).unwrap();
            assert_eq!(&bytes[4..], &limit.to_le_bytes());
        }
        assert!(absolute(R_X86_64_32S, 0, i32::MIN as i64 - 1, 4).is_err());
        assert!(absolute(R_X86_64_32S, 1, i32::MAX as i64, 4).is_err());
    }

    #[test]
    fn checked_ranges_reject_overflow() {
        assert!(checked_slice(&[1, 2], u64::MAX, 2).is_err());
        assert!(align_up(u64::MAX, 4096).is_err());
    }

    fn weak(mut bytes: Vec<u8>, index: usize) -> Vec<u8> {
        let offset = parse_object(&bytes).unwrap().sections[7].offset as usize;
        bytes[offset + index * 24 + 4] = STB_WEAK << 4;
        bytes
    }

    #[test]
    fn prefers_strong_archive_exports_then_first_weak() {
        let root = caller("_start", "hook");
        let bad = weak(caller("hook", "absent"), 1);
        let good = caller("hook", "_start");
        for members in [
            vec![bad.clone(), good.clone()],
            vec![good.clone(), bad.clone()],
            vec![weak(good, 1), bad],
        ] {
            let file = link_objects(&root, &[archive(&members)]).unwrap();
            assert_eq!(segment(&file, 0).2, 16 + 2 * 8);
        }
    }

    #[test]
    fn unresolved_weak_binds_to_zero_without_extracting_a_member() {
        let root = weak(caller("_start", "hook"), 2);
        let file = link_objects(&root, &[archive(&[caller("hook", "absent")])]).unwrap();
        let text = segment(&file, 0).0 as usize;
        assert_eq!(
            u32_at(&file, text + 17).unwrap() as i32,
            -(IMAGE_BASE as i32 + 17)
        );
    }

    #[test]
    fn redirects_defined_weak_references_to_selected_strong_export() {
        let mut root = caller("main", "hook");
        let symbols = parse_object(&root).unwrap().sections[7].offset as usize;
        put_u16(&mut root, symbols + 48 + 6, 1);
        let lib = archive(&[caller("_start", "hook"), caller("hook", "main")]);
        let file = link_objects(&weak(root, 2), &[lib]).unwrap();
        let text = segment(&file, 0).0 as usize;
        assert_eq!(u32_at(&file, text + 17).unwrap(), 15);
    }

    #[test]
    fn weak_import_uses_later_startup_but_duplicate_strong_exports_fail() {
        let root = weak(caller("main", "_start"), 2);
        let mut startup = caller("_start", "main");
        let file = link_objects(&root, &[archive(&[startup.clone()])]).unwrap();
        let text = segment(&file, 0).0 as usize;
        assert_eq!(u32_at(&file, text + 17).unwrap(), 7);

        let symbols = parse_object(&startup).unwrap().sections[7].offset as usize;
        put_u16(&mut startup, symbols + 48 + 6, 1);
        assert_eq!(
            link_objects(&root, &[archive(&[startup])]).unwrap_err(),
            "multiple definitions of symbol main"
        );
    }

    #[test]
    fn archive_start_is_a_direct_entry_and_dependency_root() {
        let root = caller("main", "main");
        let startup = caller("_start", "init");
        let lib = archive(&[caller("init", "main"), startup.clone()]);
        let file = link_objects(&root, &[lib.clone()]).unwrap();
        assert_eq!(u64_at(&file, 24).unwrap(), 0x1000_0000 + 24);
        assert_eq!(segment(&file, 0).2, 16 + 3 * 8);
        assert_eq!(
            link_objects(&test_object(), &[lib]).unwrap(),
            link(&test_object()).unwrap()
        );
        for invalid in [test_object(), weak(startup.clone(), 1)] {
            assert!(link_objects(&root, &[archive(&[invalid])])
                .unwrap_err()
                .contains("no defined _start"));
        }
        assert_eq!(
            link_objects(&root, &[archive(&[startup.clone(), startup])]).unwrap_err(),
            "ambiguous archive symbol _start"
        );
    }
}
