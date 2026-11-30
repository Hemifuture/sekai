use std::sync::{Arc, RwLock};

#[derive(Debug)]
pub struct Resource<T>(pub Arc<RwLock<T>>);

impl<T> Default for Resource<T>
where
    T: Default,
{
    fn default() -> Self {
        Self(Arc::new(RwLock::new(T::default())))
    }
}

impl<T> Clone for Resource<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> Resource<T> {
    pub fn read_resource<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        let reader = self.0.read().unwrap();
        f(&reader)
    }

    pub fn with_resource<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let mut writer = self.0.write().unwrap();
        f(&mut writer)
    }
}
