use crate::app::PublishedSphericalPresentation;
mod resource_impl;

pub type SphericalPresentationResource =
    resource_impl::Resource<Option<PublishedSphericalPresentation>>;
