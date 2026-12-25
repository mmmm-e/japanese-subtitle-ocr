//! Undo for the result table. Steps are taken back newest first.
use crate::Segment;
use std::collections::BTreeSet;

const LIMIT: usize = 30;

enum Step {
    /// The whole table was rebuilt; undo restores the earlier copy.
    Replaced {
        what: &'static str,
        rows: Vec<Segment>,
    },
    /// Rows were taken out; undo puts back only these, so later edits to others survive.
    Removed(Vec<(usize, Segment)>),
}
#[derive(Default)]
pub struct History(Vec<Step>);

impl History {
    pub fn clear(&mut self) {
        self.0.clear();
    }
    fn push(&mut self, step: Step) {
        if self.0.len() == LIMIT {
            self.0.remove(0);
        }
        self.0.push(step);
    }
    pub fn replaced(&mut self, what: &'static str, before: Vec<Segment>) {
        self.push(Step::Replaced { what, rows: before });
    }
    /// Deletes the selected rows and returns how many were removed.
    pub fn remove(&mut self, rows: &mut Vec<Segment>, selected: &BTreeSet<usize>) -> usize {
        let mut removed = Vec::new();
        for &index in selected.iter().rev() {
            if index < rows.len() {
                removed.push((index, rows.remove(index)));
            }
        }
        if removed.is_empty() {
            return 0;
        }
        // Ascending, so that putting them back one by one lands on the original indexes.
        removed.reverse();
        let count = removed.len();
        self.push(Step::Removed(removed));
        count
    }
    /// What the next undo takes back.
    pub fn label(&self) -> Option<String> {
        self.0.last().map(|step| match step {
            Step::Replaced { what, .. } => (*what).into(),
            Step::Removed(rows) => format!("자막 {}개 삭제", rows.len()),
        })
    }
    pub fn undo(&mut self, rows: &mut Vec<Segment>) -> Option<String> {
        let label = self.label()?;
        match self.0.pop()? {
            Step::Replaced { rows: before, .. } => *rows = before,
            Step::Removed(removed) => {
                for (index, row) in removed {
                    rows.insert(index.min(rows.len()), row);
                }
            }
        }
        Some(label)
    }
}
/// Extends the selection to every row with the same wording. A model that invents text on
/// empty scenes tends to repeat it.
pub fn select_same_text(rows: &[Segment], selected: &mut BTreeSet<usize>) {
    let texts: BTreeSet<&str> = selected
        .iter()
        .filter_map(|&i| rows.get(i))
        .map(|r| r.text.trim())
        .collect();
    selected.extend((0..rows.len()).filter(|&i| texts.contains(rows[i].text.trim())));
}
/// Extends the selection to every row with the same colours, usually one speaker.
pub fn select_same_colors(rows: &[Segment], selected: &mut BTreeSet<usize>) {
    let colors: Vec<_> = selected
        .iter()
        .filter_map(|&i| rows.get(i))
        .map(|r| r.colors.map(|c| (c.fill, c.outline)))
        .collect();
    let same = |r: &Segment| colors.contains(&r.colors.map(|c| (c.fill, c.outline)));
    selected.extend((0..rows.len()).filter(|&i| same(&rows[i])));
}
