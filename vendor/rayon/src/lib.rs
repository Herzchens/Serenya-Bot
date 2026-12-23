//! What `openmls` uses of `rayon`, without threads: each call gives the ordinary
//! iterator over the same items.

pub mod prelude {
    pub trait IntoParallelRefIterator<T> {
        fn par_iter(&self) -> std::slice::Iter<'_, T>;
    }

    impl<T> IntoParallelRefIterator<T> for [T] {
        fn par_iter(&self) -> std::slice::Iter<'_, T> {
            self.iter()
        }
    }

    pub trait IntoParallelIterator<T> {
        fn into_par_iter(self) -> std::vec::IntoIter<T>;
    }

    impl<T> IntoParallelIterator<T> for Vec<T> {
        fn into_par_iter(self) -> std::vec::IntoIter<T> {
            self.into_iter()
        }
    }
}
