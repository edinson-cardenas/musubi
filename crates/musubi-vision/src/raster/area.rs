//! Rectángulos dentro de una máscara.

use std::ops::Range;

/// Rectángulo en píxeles de una máscara, con el final excluido.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Area {
    pub(crate) left: usize,
    pub(crate) top: usize,
    pub(crate) right: usize,
    pub(crate) bottom: usize,
}

impl Area {
    pub(crate) fn width(self) -> usize {
        self.right - self.left
    }

    pub(crate) fn height(self) -> usize {
        self.bottom - self.top
    }

    pub(crate) fn area(self) -> usize {
        self.width() * self.height()
    }

    /// Lo que comparten. `None` si no se tocan.
    pub(crate) fn intersection(self, other: Self) -> Option<Self> {
        let shared = Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        };
        (shared.left < shared.right && shared.top < shared.bottom).then_some(shared)
    }

    /// Índices de los píxeles de cada fila.
    pub(crate) fn rows(self, width: usize) -> impl Iterator<Item = Range<usize>> {
        (self.top..self.bottom).map(move |y| y * width + self.left..y * width + self.right)
    }

    pub(crate) fn count(self, mask: &[bool], width: usize) -> usize {
        let rows = self.rows(width).map(|row| &mask[row]);
        rows.flatten().filter(|&&set| set).count()
    }
}

/// Rectángulo que ocupa la máscara. `None` si está vacía.
pub(crate) fn bounds(mask: &[bool], (width, _): (usize, usize)) -> Option<Area> {
    let mut found: Option<Area> = None;
    for (y, row) in mask.chunks_exact(width).enumerate() {
        let Some((left, right)) = ends(row) else {
            continue;
        };
        let area = found.get_or_insert(Area {
            left,
            top: y,
            right,
            bottom: y + 1,
        });
        area.left = area.left.min(left);
        area.right = area.right.max(right);
        area.bottom = y + 1;
    }
    found
}

/// Principio y final de lo que ocupa la máscara en una fila.
pub(crate) fn ends(row: &[bool]) -> Option<(usize, usize)> {
    let left = row.iter().position(|&set| set)?;
    let right = row.iter().rposition(|&set| set)? + 1;
    Some((left, right))
}
