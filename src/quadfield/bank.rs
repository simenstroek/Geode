//! The patch bank: every patch of a model with the border the filler got, written by `patches::run` when GEODE_BANK=<dir>
//! is set and read by the `fill_bank` test, which refills each patch alone with the current filler (`fill::alone`).
//!
//! Text format, one patch per `P` line: `P id whole sides truth_quads truth_way`, then per side `S points` and one `x y z`
//! line per point (a side's last point is the next side's first). The header line `H` carries the SDF path, the dense mesh's
//! mean edge `size` (the projection step), the quad `target` edge and `tris`.

use super::V3;
use std::fmt::Write;

pub struct Entry {
    pub id: u32,
    /// The patch is flat enough for the searched filler.
    pub whole: bool,
    pub sides: Vec<Vec<V3>>,
    /// What the full run's fill made of this patch (quads before smoothing, and the way), to check the replay.
    pub truth_quads: usize,
    pub truth_way: Option<usize>,
}

pub struct Bank {
    pub sdf: String,
    pub size: f64,
    pub target: f64,
    pub tris: f64,
    pub entries: Vec<Entry>,
}

impl Bank {
    pub fn write(&self, path: &std::path::Path) {
        let mut s = String::new();
        writeln!(s, "H {} {:?} {:?} {:?}", self.sdf.replace(' ', "%20"), self.size, self.target, self.tris).unwrap();
        for e in &self.entries {
            let way = e.truth_way.map_or(-1, |w| w as i64);
            writeln!(s, "P {} {} {} {} {way}", e.id, e.whole as u8, e.sides.len(), e.truth_quads).unwrap();
            for side in &e.sides {
                writeln!(s, "S {}", side.len()).unwrap();
                for p in side {
                    writeln!(s, "{:?} {:?} {:?}", p[0], p[1], p[2]).unwrap();
                }
            }
        }
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, s).unwrap();
    }

    pub fn read(path: &std::path::Path) -> Bank {
        let text = std::fs::read_to_string(path).unwrap();
        let mut lines = text.lines();
        let h: Vec<&str> = lines.next().unwrap().split(' ').collect();
        let mut bank = Bank { sdf: h[1].replace("%20", " "), size: h[2].parse().unwrap(), target: h[3].parse().unwrap(), tris: h[4].parse().unwrap(), entries: Vec::new() };
        let mut lines = lines.peekable();
        while let Some(line) = lines.next() {
            let w: Vec<&str> = line.split(' ').collect();
            assert_eq!(w[0], "P");
            let sides_n: usize = w[3].parse().unwrap();
            let way: i64 = w[5].parse().unwrap();
            let mut entry = Entry { id: w[1].parse().unwrap(), whole: w[2] == "1", sides: Vec::new(), truth_quads: w[4].parse().unwrap(), truth_way: (way >= 0).then_some(way as usize) };
            for _ in 0..sides_n {
                let n: usize = lines.next().unwrap().split(' ').nth(1).unwrap().parse().unwrap();
                entry.sides.push((0..n).map(|_| {
                    let mut c = lines.next().unwrap().split(' ').map(|x| x.parse::<f64>().unwrap());
                    [c.next().unwrap(), c.next().unwrap(), c.next().unwrap()]
                }).collect());
            }
            bank.entries.push(entry);
        }
        bank
    }
}
