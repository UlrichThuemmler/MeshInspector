//! Mehrfachselektion eines Tabs: die Menge der selektierten Meshes und der Anker, von
//! dem aus Shift+Klick im Outliner einen Bereich aufspannt. Reine Logik ohne UI, damit
//! Outliner, Viewport und Hotkeys dieselben Regeln benutzen (und Tests sie prüfen).

use std::collections::BTreeSet;

use crate::scene::MeshId;

#[derive(Clone, Debug, Default)]
pub struct Selection {
    meshes: BTreeSet<MeshId>,
    /// Das zuletzt direkt angeklickte Mesh. Bleibt bei Shift+Klick stehen, damit sich
    /// ein Bereich von derselben Stelle aus mehrfach neu aufziehen lässt.
    anchor: Option<MeshId>,
}

impl Selection {
    pub fn contains(&self, id: MeshId) -> bool {
        self.meshes.contains(&id)
    }

    pub fn is_empty(&self) -> bool {
        self.meshes.is_empty()
    }

    /// Aufsteigend nach Mesh-ID.
    pub fn iter(&self) -> impl Iterator<Item = MeshId> + '_ {
        self.meshes.iter().copied()
    }

    /// Das eine Mesh, das Stellen ohne Mehrfachselektion meinen (Scrollen im Outliner,
    /// `selected_mesh` der Plugin-API): das zuletzt angeklickte, solange es selektiert
    /// ist, sonst das erste der Menge.
    pub fn primary(&self) -> Option<MeshId> {
        self.anchor
            .filter(|id| self.meshes.contains(id))
            .or_else(|| self.meshes.first().copied())
    }

    pub fn clear(&mut self) {
        self.meshes.clear();
        self.anchor = None;
    }

    /// Einfacher Klick im Viewport: genau dieses Mesh, ins Leere geklickt keins.
    pub fn set(&mut self, id: Option<MeshId>) {
        self.meshes.clear();
        self.meshes.extend(id);
        self.anchor = id;
    }

    /// Einfacher Klick im Outliner: wie `set`, aber ein Klick auf das einzige selektierte
    /// Mesh hebt die Selektion auf.
    pub fn click(&mut self, id: MeshId) {
        if self.meshes.len() == 1 && self.meshes.contains(&id) {
            self.clear();
        } else {
            self.set(Some(id));
        }
    }

    /// Ctrl+Klick: hinzufügen, oder entfernen, wenn das Mesh schon selektiert war.
    pub fn toggle(&mut self, id: MeshId) {
        if !self.meshes.remove(&id) {
            self.meshes.insert(id);
        }
        // Auch beim Entfernen: Der nächste Shift+Klick geht von der zuletzt berührten
        // Zeile aus, wie im Explorer.
        self.anchor = Some(id);
    }

    /// Shift+Klick: alles zwischen Anker und `to` in der Reihenfolge `order` (so, wie der
    /// Outliner gerade sortiert und gefiltert ist). `extend` (Ctrl+Shift) behält die
    /// bisherige Selektion. Ohne brauchbaren Anker ist es ein einfacher Klick.
    pub fn select_range(&mut self, order: &[MeshId], to: MeshId, extend: bool) {
        let position = |id: MeshId| order.iter().position(|other| *other == id);
        let (Some(from), Some(target)) = (self.anchor.and_then(position), position(to)) else {
            if !extend {
                self.meshes.clear();
            }
            self.meshes.insert(to);
            self.anchor = Some(to);
            return;
        };
        if !extend {
            self.meshes.clear();
        }
        let (first, last) = (from.min(target), from.max(target));
        self.meshes.extend(order[first..=last].iter().copied());
    }

    /// Ctrl+A. Der Anker bleibt, wenn sein Mesh dabei ist.
    pub fn select_all(&mut self, ids: impl IntoIterator<Item = MeshId>) {
        self.meshes = ids.into_iter().collect();
        self.anchor = self.anchor.filter(|id| self.meshes.contains(id));
    }

    /// Ctrl+I: kehrt die Selektion unter `ids` um. Was nicht in `ids` steht (versteckte
    /// Meshes), bleibt, wie es ist. Der Anker bleibt, wenn sein Mesh selektiert bleibt.
    pub fn invert(&mut self, ids: impl IntoIterator<Item = MeshId>) {
        for id in ids {
            if !self.meshes.remove(&id) {
                self.meshes.insert(id);
            }
        }
        self.anchor = self.anchor.filter(|id| self.meshes.contains(id));
    }

    /// Behält nur Meshes, für die `keep` gilt (Variantenwechsel).
    pub fn retain(&mut self, keep: impl Fn(MeshId) -> bool) {
        self.meshes.retain(|id| keep(*id));
        self.anchor = self.anchor.filter(|id| keep(*id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(selection: &Selection) -> Vec<u32> {
        selection.iter().map(|id| id.0).collect()
    }

    fn order(list: &[u32]) -> Vec<MeshId> {
        list.iter().map(|i| MeshId(*i)).collect()
    }

    #[test]
    fn plain_click_replaces_and_empty_click_clears() {
        let mut s = Selection::default();
        s.set(Some(MeshId(2)));
        s.toggle(MeshId(5));
        s.set(Some(MeshId(3)));
        assert_eq!(ids(&s), [3]);
        s.set(None);
        assert!(s.is_empty());
        assert_eq!(s.primary(), None);
    }

    #[test]
    fn outliner_click_on_the_only_selected_mesh_deselects() {
        let mut s = Selection::default();
        s.click(MeshId(1));
        assert_eq!(ids(&s), [1]);
        s.click(MeshId(1));
        assert!(s.is_empty());

        // Aus einer Mehrfachselektion heraus bleibt das angeklickte Mesh übrig.
        s.click(MeshId(1));
        s.toggle(MeshId(2));
        s.click(MeshId(1));
        assert_eq!(ids(&s), [1]);
    }

    #[test]
    fn toggle_adds_and_removes() {
        let mut s = Selection::default();
        s.toggle(MeshId(4));
        s.toggle(MeshId(1));
        assert_eq!(ids(&s), [1, 4]);
        assert_eq!(s.primary(), Some(MeshId(1)));

        s.toggle(MeshId(1));
        assert_eq!(ids(&s), [4]);
        // Das abgewählte Mesh ist nicht mehr das „eine" selektierte.
        assert_eq!(s.primary(), Some(MeshId(4)));
    }

    #[test]
    fn range_follows_the_displayed_order_in_both_directions() {
        // Outliner nach Tris sortiert: die IDs liegen durcheinander.
        let shown = order(&[7, 2, 9, 0, 4]);
        let mut s = Selection::default();
        s.set(Some(MeshId(2)));
        s.select_range(&shown, MeshId(0), false);
        assert_eq!(ids(&s), [0, 2, 9]);

        // Der Anker bleibt: ein zweiter Shift+Klick zieht den Bereich neu auf.
        s.select_range(&shown, MeshId(7), false);
        assert_eq!(ids(&s), [2, 7]);
        assert_eq!(s.primary(), Some(MeshId(2)));
    }

    #[test]
    fn range_with_ctrl_keeps_the_existing_selection() {
        let shown = order(&[0, 1, 2, 3, 4, 5]);
        let mut s = Selection::default();
        s.set(Some(MeshId(0)));
        s.toggle(MeshId(3));
        s.select_range(&shown, MeshId(5), true);
        assert_eq!(ids(&s), [0, 3, 4, 5]);
    }

    #[test]
    fn range_without_usable_anchor_is_a_plain_click() {
        let shown = order(&[0, 1, 2]);
        let mut s = Selection::default();
        s.select_range(&shown, MeshId(1), false);
        assert_eq!(ids(&s), [1]);

        // Anker durch den Suchfilter ausgeblendet: kein Bereich ins Unsichtbare.
        s.set(Some(MeshId(8)));
        s.select_range(&shown, MeshId(2), false);
        assert_eq!(ids(&s), [2]);
        // … und der Klick ist der neue Anker.
        s.select_range(&shown, MeshId(0), false);
        assert_eq!(ids(&s), [0, 1, 2]);
    }

    #[test]
    fn invert_swaps_only_the_given_meshes() {
        let mut s = Selection::default();
        s.set(Some(MeshId(1)));
        s.toggle(MeshId(7));
        // 7 ist versteckt und steht deshalb nicht in der Liste: bleibt selektiert.
        s.invert(order(&[0, 1, 2, 3]));
        assert_eq!(ids(&s), [0, 2, 3, 7]);
        assert_eq!(s.primary(), Some(MeshId(7)));
        // Zweimal umkehren ergibt den Ausgangszustand.
        s.invert(order(&[0, 1, 2, 3]));
        assert_eq!(ids(&s), [1, 7]);

        // Ohne Selektion ist die Umkehrung „alles", mit allem selektiert „nichts".
        let mut s = Selection::default();
        s.invert(order(&[0, 1]));
        assert_eq!(ids(&s), [0, 1]);
        s.invert(order(&[0, 1]));
        assert!(s.is_empty());
        assert_eq!(s.primary(), None);
    }

    #[test]
    fn select_all_and_retain() {
        let mut s = Selection::default();
        s.set(Some(MeshId(1)));
        s.select_all(order(&[0, 1, 2, 3]));
        assert_eq!(ids(&s), [0, 1, 2, 3]);
        assert_eq!(s.primary(), Some(MeshId(1)));

        s.retain(|id| id.0 != 1);
        assert_eq!(ids(&s), [0, 2, 3]);
        assert_eq!(s.primary(), Some(MeshId(0)));
    }
}
