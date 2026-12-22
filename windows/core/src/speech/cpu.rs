//! How many threads the encoder should use.

/// One physical core. `efficiency` is Windows' efficiency class: higher means faster.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Core {
    pub efficiency: u8,
}

/// More threads than this stop helping: the encoder becomes limited by memory bandwidth.
const MOST: usize = 6;

/// The encoder splits every operation evenly and waits for the slowest thread, so hyper-threads and slow
/// cores hold the fast ones back. Use the fast cores; if a chip only has one or two (thin laptops with
/// "2P + 8E"), top up with slower ones, which still beats leaving most of the chip idle.
pub fn encoder_threads(cores: &[Core]) -> usize {
    let Some(best) = cores.iter().map(|c| c.efficiency).max() else { return 2 };
    let fast = cores.iter().filter(|c| c.efficiency == best).count();
    let wanted = if fast >= 4 { fast } else { cores.len().min(4) };
    wanted.clamp(1, MOST)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chip(fast: usize, slow: usize) -> Vec<Core> {
        let core = |efficiency| Core { efficiency };
        std::iter::repeat_n(core(1), fast).chain(std::iter::repeat_n(core(0), slow)).collect()
    }

    #[test]
    fn picks_fast_cores_first() {
        assert_eq!(encoder_threads(&chip(4, 0)), 4); // quad-core laptop
        assert_eq!(encoder_threads(&chip(0, 2)), 2); // old dual-core
        assert_eq!(encoder_threads(&chip(1, 0)), 1); // small VM
        assert_eq!(encoder_threads(&chip(2, 8)), 4); // thin hybrid laptop
        assert_eq!(encoder_threads(&chip(4, 8)), 4);
        assert_eq!(encoder_threads(&chip(8, 16)), 6);
        assert_eq!(encoder_threads(&chip(12, 0)), 6); // Snapdragon X Elite
        assert_eq!(encoder_threads(&[]), 2);
    }
}
