//! Finds what a picture is of, where the system can't: BiRefNet by Peng Zheng
//! and others (<https://github.com/ZhengPeng7/BiRefNet>, MIT), the author's own
//! weights, on the ggml runtime captions use. The graphics card runs it where
//! it has the room, else the processor does.
use crate::{ggml::Machine, runtime::Runtime, tensors::Tensors};
use sha2::{Digest, Sha256};
use std::{
    cell::Cell,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

mod network;
use network::{Graph, Tensor, Weights};

/// The width and height of the picture the network looks at.
pub const SIDE: usize = 1024;
/// The SHA-256 of the header of the one file this network is written for:
/// each tensor's name, type and shape.
const HEADER: &str = "a07900357e60dce15f5e5bec0d9bb2c94323be47b10870a7f4d7ab95fb88b689";
/// What the card has to have free: what the network takes at its most, and
/// some to go on drawing with.
const FREE: usize = 3_500_000_000;
/// How long the card may take to have what was given back.
const ROOM: Duration = Duration::from_millis(1500);

/// How many steps the processor takes, and how much of its time has gone
/// after each tenth of them: the finest layers take long.
const STEPS: f64 = 1883.0;
const GONE: [f64; 11] = [0.0, 0.15, 0.22, 0.32, 0.41, 0.46, 0.48, 0.51, 0.55, 0.59, 1.0];

/// How much of a picture is done after so many `steps`.
fn done(steps: u32) -> f64 {
    let tenths = (f64::from(steps) / STEPS * 10.0).min(10.0);
    let from = (tenths as usize).min(9);
    GONE[from] + (GONE[from + 1] - GONE[from]) * (tenths - from as f64)
}

/// What was found in a picture.
pub struct Found {
    /// How much of each sample is the subject, 0 to 255.
    pub mask: Vec<u8>,
    /// How long the processor took for it, when it did it.
    pub slow: Option<Duration>,
}

/// Has the rest of the app give back what it holds on the card and doesn't
/// need right now. It may take that again once what comes back is dropped.
pub type MakeRoom = Box<dyn Fn() -> Box<dyn std::any::Any>>;

/// Loads with the first picture, and frees everything when dropped.
pub struct Subject {
    make_room: MakeRoom,
    dir: PathBuf,
    file: PathBuf,
    network: Option<Network>,
    /// The card couldn't do it.
    card_failed: bool,
}

struct Network {
    input: Tensor,
    output: Tensor,
    machine: Machine,
    _weights: Weights,
}

/// Whether to run on a card of this `name`, `make_room` being asked for what
/// isn't `free` by itself.
fn suits(name: &str, free: &dyn Fn() -> usize, make_room: impl FnOnce()) -> bool {
    // AMD's driver can take the whole desktop down with it: not before that is understood.
    if ["AMD", "Radeon", "RADV"].iter().any(|of| name.contains(of)) {
        return false;
    }
    if free() >= FREE {
        return true;
    }
    make_room();
    let since = Instant::now();
    while free() < FREE {
        if since.elapsed() > ROOM {
            return false;
        }
        std::thread::sleep(ROOM / 30);
    }
    true
}

/// Half of what runs at once: hyperthreads add nothing here, and the rest
/// of the app stays quick.
fn threads() -> usize {
    let all = std::thread::available_parallelism().map_or(4, |n| n.get());
    (all / 2).max(all.min(4))
}

impl Network {
    /// None when `go` said not to go on.
    fn load(of: &Subject, go: &dyn Fn() -> bool) -> Result<Option<Self>, String> {
        let mut tensors = open(&of.file)?;
        // Held until everything this takes is taken.
        let mut room = None;
        let mut machine = Machine::open(&of.dir, threads(), network::NODES, |name, free| {
            !of.card_failed && suits(name, free, || room = Some((of.make_room)()))
        })?;
        if machine.api.conv_2d_deform.is_none() {
            return Err("This runtime can’t find subjects.".into());
        }
        let Some(weights) = Weights::load(&mut tensors, &mut machine, go)? else { return Ok(None) };
        let mut ends = None;
        machine.plan(network::ROOM, |api, ctx| {
            let graph = Graph { api, ctx, weights: &weights };
            let input = graph.input();
            let output = graph.matte(input);
            ends = Some((input, output));
            output.at
        })?;
        let (input, output) = ends.expect("planned");
        Ok(Some(Self { input, output, machine, _weights: weights }))
    }

    fn run(&self, picture: &[f32], step: &dyn Fn(f64) -> bool) -> Option<Vec<u8>> {
        self.machine.set(self.input.at, picture);
        let mut steps = 0;
        let went = self.machine.compute(|| {
            steps += 1;
            step(done(steps))
        });
        if !went {
            return None;
        }
        let mut matte = vec![0f32; SIDE * SIDE];
        self.machine.get(self.output.at, &mut matte);
        let whole = matte.iter().all(|v| v.is_finite());
        whole.then(|| matte.iter().map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8).collect())
    }
}

/// The weights, when they are the ones this was written for.
fn open(file: &Path) -> Result<Tensors, String> {
    let mut from = std::fs::File::open(file).map_err(|e| format!("The model can’t be read: {e}"))?;
    let mut len = [0; 8];
    from.read_exact(&mut len).map_err(|e| e.to_string())?;
    let mut header = vec![];
    from.take(u64::from_le_bytes(len).min(1 << 20)).read_to_end(&mut header).map_err(|e| e.to_string())?;
    let sum: String = Sha256::digest(&header).iter().map(|b| format!("{b:02x}")).collect();
    if sum != HEADER {
        return Err("The model file is damaged.".into());
    }
    Tensors::open(file, "model")
}

impl Subject {
    pub fn new(runtime: &Runtime, file: &Path, make_room: MakeRoom) -> Self {
        Self { make_room, dir: runtime.dir.clone(), file: file.to_owned(), network: None, card_failed: false }
    }

    /// Looks at a picture of [`SIDE`] × [`SIDE`]: all of its red, then green,
    /// then blue samples, 0 to 1. `step` hears how far it is, 0 to 1, and says
    /// whether to stop: then None comes back.
    pub fn look(&mut self, picture: &[f32], step: &dyn Fn(f64) -> bool) -> Result<Option<Found>, String> {
        assert_eq!(picture.len(), SIDE * SIDE * 3);
        let stopped = Cell::new(false);
        let step = |share: f64| {
            stopped.set(stopped.get() || crate::lifetime::closing() || step(share));
            stopped.get()
        };
        loop {
            if self.network.is_none() {
                self.network = match Network::load(self, &|| !step(0.0)) {
                    Ok(Some(network)) => Some(network),
                    Ok(None) => return Ok(None),
                    Err(error) if !self.card_failed && !stopped.get() => {
                        eprintln!("[cutout] {error} Trying the processor.");
                        self.card_failed = true;
                        continue;
                    }
                    Err(error) => return Err(error),
                };
            }
            let network = self.network.as_ref().expect("loaded above");
            let (slow, since) = (network.machine.is_cpu(), Instant::now());
            let mask = network.run(picture, &step);
            if step(1.0) {
                return Ok(None);
            }
            match mask {
                Some(mask) => return Ok(Some(Found { mask, slow: slow.then(|| since.elapsed()) })),
                None if slow => return Err("The subject couldn’t be looked for.".into()),
                // Something else took the card's memory, or the card itself went.
                None => {
                    eprintln!("[cutout] The card couldn’t finish. Trying the processor.");
                    self.network = None;
                    self.card_failed = true;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_gets_done_step_by_step() {
        assert_eq!((done(0), done(STEPS as u32), done(5000)), (0.0, 1.0, 1.0));
        assert!((1..2000).all(|n| done(n) >= done(n - 1)));
    }

    #[test]
    fn the_card_is_used_where_it_has_the_room_and_is_trusted() {
        let (nvidia, never) = ("NVIDIA GeForce RTX 3060 Ti", || panic!("there is room"));
        assert!(suits(nvidia, &|| FREE, never));
        assert!(!suits(nvidia, &|| FREE - 1, || ()));
        assert!(!suits("AMD Radeon RX 6700 XT (RADV NAVI22)", &|| 12 << 30, never));
        let free = Cell::new(FREE / 2);
        assert!(suits(nvidia, &|| free.get(), || free.set(FREE)), "the app gave some back");
    }

    #[test]
    fn another_file_is_not_the_model() {
        let path = std::env::temp_dir().join(format!("pm-subject-{}", std::process::id()));
        std::fs::write(&path, [2, 0, 0, 0, 0, 0, 0, 0, b'{', b'}']).unwrap();
        assert!(open(&path).is_err_and(|e| e.contains("damaged")));
        std::fs::remove_file(path).unwrap();
    }
}
