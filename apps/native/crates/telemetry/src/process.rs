//! Linux: this process and its program, for a crash's log (`crash_log`) and
//! for the reports made here.

/// When this process started (seconds since 1970).
pub fn started() -> Option<f64> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    // Numbers after the program's name, which is in brackets and may hold
    // anything: the start is the 22nd field, in ticks since the computer's.
    let ticks: f64 = stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse().ok()?;
    let clock = |id| {
        // SAFETY: fills the time it is given.
        unsafe {
            let mut time: libc::timespec = std::mem::zeroed();
            libc::clock_gettime(id, &mut time);
            time.tv_sec as f64 + time.tv_nsec as f64 / 1e9
        }
    };
    // SAFETY: asks for a number.
    let second = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
    Some(clock(libc::CLOCK_REALTIME) - clock(libc::CLOCK_BOOTTIME) + ticks / second)
}

/// The program as it lies in memory.
pub struct Program {
    pub start: u64,
    pub size: u64,
    /// The linker's id of this very build, which its debug file has too.
    pub build_id: Vec<u8>,
}

pub fn program() -> Option<Program> {
    // SAFETY: the kernel says where the program's headers are, how many, and
    // that they are in memory; they say where its notes are.
    unsafe {
        let headers = std::slice::from_raw_parts(
            std::ptr::with_exposed_provenance::<libc::Elf64_Phdr>(libc::getauxval(libc::AT_PHDR) as usize),
            libc::getauxval(libc::AT_PHNUM) as usize,
        );
        let own = headers.iter().find(|h| h.p_type == libc::PT_PHDR)?;
        let start = (headers.as_ptr() as u64).checked_sub(own.p_vaddr)?;
        let end = headers.iter().filter(|h| h.p_type == libc::PT_LOAD).map(|h| h.p_vaddr + h.p_memsz).max()?;
        let build_id = headers.iter().filter(|h| h.p_type == libc::PT_NOTE).find_map(|h| {
            let at = std::ptr::with_exposed_provenance::<u8>((start + h.p_vaddr) as usize);
            build_id(std::slice::from_raw_parts(at, h.p_memsz as usize))
        });
        Some(Program { start, size: end, build_id: build_id.unwrap_or_default() })
    }
}

/// The GNU build id among a program's notes: each has the length of its
/// owner, of its text and its kind, then both, filled up to four bytes.
fn build_id(mut notes: &[u8]) -> Option<Vec<u8>> {
    const BUILD_ID: u32 = 3;
    while let Some((head, rest)) = notes.split_at_checked(12) {
        let [owner, text, kind] =
            [0, 4, 8].map(|i| u32::from_ne_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]));
        let (owner, rest) = rest.split_at_checked(owner.next_multiple_of(4) as usize)?;
        if kind == BUILD_ID && owner == b"GNU\0" {
            return rest.get(..text as usize).map(<[u8]>::to_vec);
        }
        notes = rest.get(text.next_multiple_of(4) as usize..)?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_knows_where_it_is_and_which_build() {
        let program = program().unwrap();
        let here = the_program_knows_where_it_is_and_which_build as *const () as u64;
        assert!((program.start..program.start + program.size).contains(&here));
        assert!(program.build_id.len() >= 8, "{:?}", program.build_id);
    }

    #[test]
    fn a_build_id_is_found_behind_other_notes() {
        let note = |owner: &[u8], kind: u32, text: &[u8]| {
            let mut note: Vec<u8> = [owner.len() as u32, text.len() as u32, kind].iter().flat_map(|n| n.to_ne_bytes()).collect();
            note.extend(owner);
            note.extend(text);
            note.resize(note.len().next_multiple_of(4), 0);
            note
        };
        let notes = [note(b"GNU\0", 1, &[0; 16]), note(b"stapsdt\0", 3, &[9; 5]), note(b"GNU\0", 3, &[7; 20])].concat();
        assert_eq!(build_id(&notes), Some(vec![7; 20]));
        assert_eq!(build_id(&notes[..40]), None);
    }
}
