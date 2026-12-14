use crate::dev_build::Build;
use crate::native::recipe_build::PlaceLink;
use std::io;
use std::sync::Arc;

pub trait DevRetainedBuild {
    fn installed_product(
        &mut self,
        install: &crate::installation::Installed,
        compiler: hirsel_core_ids::CompilerIdentity,
        name: &str,
    ) -> io::Result<Option<Arc<crate::CoreImage>>>;

    fn place_link(&mut self) -> &mut PlaceLink;
}

impl DevRetainedBuild for Build<'_> {
    fn installed_product(
        &mut self,
        install: &crate::installation::Installed,
        compiler: hirsel_core_ids::CompilerIdentity,
        name: &str,
    ) -> io::Result<Option<Arc<crate::CoreImage>>> {
        let image = install.selected_product(compiler, name, self.session.installed.as_ref())?;
        self.session.installed.clone_from(&image);
        Ok(image)
    }

    fn place_link(&mut self) -> &mut PlaceLink {
        let retained = self
            .session
            .retained
            .get_or_insert_with(|| Box::new(PlaceLink::default()));
        if !retained.is::<PlaceLink>() {
            *retained = Box::new(PlaceLink::default());
        }
        retained
            .downcast_mut()
            .unwrap_or_else(|| unreachable!("the slot holds a place link after the check above"))
    }
}
