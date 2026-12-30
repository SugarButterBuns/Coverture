//! List data: the [`Model`] trait, [`VecModel`] and the shared handle [`ModelRc`].
//!
//! The interface is rebuilt from state for every frame, so a model does not track who reads it:
//! telling it that a row changed ([`ModelNotify`]) just asks for a new frame.

use std::any::Any;
use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

/// Rows of a list. Only the rows on screen are asked for.
pub trait Model {
    type Data;
    fn row_count(&self) -> usize;
    fn row_data(&self, row: usize) -> Option<Self::Data>;
    fn set_row_data(&self, _row: usize, _data: Self::Data) {}
    /// A cheap number telling what sort of row this is, so that a list with rows of different
    /// heights can be laid out without building every row. `None`: look at the row itself.
    fn class(&self, _row: usize) -> Option<u32> {
        None
    }
    /// Every row has the same class.
    fn uniform(&self) -> bool {
        false
    }
    /// For downcasting a [`ModelRc`] back to the concrete model.
    fn as_any(&self) -> &dyn Any {
        &()
    }
    fn iter(&self) -> ModelIter<'_, Self::Data>
    where
        Self: Sized,
    {
        ModelIter { model: self, row: 0 }
    }
}

/// Iterator over the rows of a model.
pub struct ModelIter<'a, T> {
    model: &'a dyn Model<Data = T>,
    row: usize,
}

impl<T> Iterator for ModelIter<'_, T> {
    type Item = T;
    fn next(&mut self) -> Option<T> {
        if self.row >= self.model.row_count() {
            return None;
        }
        self.row += 1;
        self.model.row_data(self.row - 1)
    }
}

/// Announces changes of a model: each one asks for a new frame.
#[derive(Default)]
pub struct ModelNotify;

impl ModelNotify {
    pub fn row_changed(&self, _row: usize) {
        crate::mark_dirty();
    }
    pub fn row_added(&self, _index: usize, _count: usize) {
        crate::mark_dirty();
    }
    pub fn row_removed(&self, _index: usize, _count: usize) {
        crate::mark_dirty();
    }
    pub fn reset(&self) {
        crate::mark_dirty();
    }
}

/// A model over a vector.
pub struct VecModel<T> {
    rows: RefCell<Vec<T>>,
    notify: ModelNotify,
}

impl<T> Default for VecModel<T> {
    fn default() -> Self {
        Self::from(Vec::new())
    }
}
impl<T> From<Vec<T>> for VecModel<T> {
    fn from(v: Vec<T>) -> Self {
        VecModel { rows: RefCell::new(v), notify: ModelNotify }
    }
}

impl<T: Clone + 'static> VecModel<T> {
    pub fn set_vec(&self, v: Vec<T>) {
        *self.rows.borrow_mut() = v;
        self.notify.reset();
    }
    pub fn push(&self, v: T) {
        self.rows.borrow_mut().push(v);
        self.notify.reset();
    }
    pub fn remove(&self, i: usize) -> T {
        let r = self.rows.borrow_mut().remove(i);
        self.notify.reset();
        r
    }
    pub fn insert(&self, i: usize, v: T) {
        self.rows.borrow_mut().insert(i, v);
        self.notify.reset();
    }
}

impl<T: Clone + 'static> Model for VecModel<T> {
    type Data = T;
    fn row_count(&self) -> usize {
        self.rows.borrow().len()
    }
    fn row_data(&self, row: usize) -> Option<T> {
        self.rows.borrow().get(row).cloned()
    }
    fn set_row_data(&self, row: usize, data: T) {
        if let Some(r) = self.rows.borrow_mut().get_mut(row) {
            *r = data;
        }
        self.notify.row_changed(row);
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// A shared handle to any model; the default one is empty.
pub struct ModelRc<T>(Option<Rc<dyn Model<Data = T>>>);

impl<T> ModelRc<T> {
    pub fn new(model: impl Model<Data = T> + 'static) -> Self {
        ModelRc(Some(Rc::new(model)))
    }
}
impl<T> Default for ModelRc<T> {
    fn default() -> Self {
        ModelRc(None)
    }
}
impl<T> Clone for ModelRc<T> {
    fn clone(&self) -> Self {
        ModelRc(self.0.clone())
    }
}
impl<T, M: Model<Data = T> + 'static> From<Rc<M>> for ModelRc<T> {
    fn from(m: Rc<M>) -> Self {
        ModelRc(Some(m))
    }
}
impl<T: Clone + 'static> From<Vec<T>> for ModelRc<T> {
    fn from(v: Vec<T>) -> Self {
        ModelRc::new(VecModel::from(v))
    }
}
impl<T: Clone + 'static, const N: usize> From<[T; N]> for ModelRc<T> {
    fn from(v: [T; N]) -> Self {
        ModelRc::new(VecModel::from(Vec::from(v)))
    }
}
impl<T> PartialEq for ModelRc<T> {
    fn eq(&self, o: &Self) -> bool {
        match (&self.0, &o.0) {
            // Compare the data pointers only: the vtable of one type may exist more than once.
            (Some(a), Some(b)) => std::ptr::addr_eq(Rc::as_ptr(a), Rc::as_ptr(b)),
            (None, None) => true,
            _ => false,
        }
    }
}
impl<T> fmt::Debug for ModelRc<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ModelRc({} rows)", self.row_count())
    }
}
impl<T> Model for ModelRc<T> {
    type Data = T;
    fn row_count(&self) -> usize {
        self.0.as_ref().map_or(0, |m| m.row_count())
    }
    fn row_data(&self, row: usize) -> Option<T> {
        self.0.as_ref()?.row_data(row)
    }
    fn class(&self, row: usize) -> Option<u32> {
        self.0.as_ref().and_then(|m| m.class(row))
    }
    fn uniform(&self) -> bool {
        self.0.as_ref().is_none_or(|m| m.uniform())
    }
    fn set_row_data(&self, row: usize, data: T) {
        if let Some(m) = &self.0 {
            m.set_row_data(row, data);
        }
    }
    fn as_any(&self) -> &dyn Any {
        match &self.0 {
            Some(m) => m.as_any(),
            None => &(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vec_model_and_handle() {
        let m = Rc::new(VecModel::from(vec![1, 2, 3]));
        let rc = ModelRc::from(m.clone());
        assert_eq!(rc, rc.clone());
        assert_ne!(rc, ModelRc::from(vec![1, 2, 3]));
        m.set_row_data(1, 9);
        assert_eq!(rc.iter().collect::<Vec<_>>(), [1, 9, 3]);
        assert_eq!(rc.row_data(3), None);
        assert!(rc.as_any().downcast_ref::<VecModel<i32>>().is_some());
        assert_eq!(ModelRc::<i32>::default().row_count(), 0);
    }
}
