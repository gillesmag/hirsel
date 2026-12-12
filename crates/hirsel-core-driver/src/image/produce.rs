//! Package image publication (`CoreImage` snapshots).
use super::*;

enum ProducedPackage {
    Retained(Arc<CheckProduct>, Option<Arc<CoreImage>>),
    OnDisk(ContentHash),
}

impl Driver {
    /// Use the ordinary request path with an explicit image output product.
    pub fn produce_image(
        &mut self,
        request: CheckRequest,
        meter: &mut Meter,
    ) -> io::Result<(Arc<CheckProduct>, Option<Arc<CoreImage>>)> {
        self.produce_package(
            ImageInput::prepare(request, false)?,
            meter,
            true,
            ContentHash::default(),
        )
    }

    pub(crate) fn produce_package(
        &mut self,
        input: ImageInput,
        meter: &mut Meter,
        require_complete: bool,
        source_stamp: ContentHash,
    ) -> io::Result<(Arc<CheckProduct>, Option<Arc<CoreImage>>)> {
        match self.produce_package_inner(input, meter, require_complete, source_stamp, true)? {
            ProducedPackage::Retained(product, image) => Ok((product, image)),
            ProducedPackage::OnDisk(_) => unreachable!("retain_product=true returns Retained"),
        }
    }

    /// Check and publish a package image on disk, releasing the full checked
    /// product's files and definitions before committing packs so peak memory
    /// stays bounded. Returns the rejected check product on refusal.
    pub(crate) fn produce_package_on_disk(
        &mut self,
        input: ImageInput,
        meter: &mut Meter,
        require_complete: bool,
        source_stamp: ContentHash,
    ) -> io::Result<Result<ContentHash, Arc<CheckProduct>>> {
        match self.produce_package_inner(input, meter, require_complete, source_stamp, false)? {
            ProducedPackage::OnDisk(identity) => Ok(Ok(identity)),
            ProducedPackage::Retained(product, None) => Ok(Err(product)),
            ProducedPackage::Retained(_, Some(_)) => {
                unreachable!("retain_product=false never returns a live image")
            }
        }
    }

    fn produce_package_inner(
        &mut self,
        input: ImageInput,
        meter: &mut Meter,
        require_complete: bool,
        source_stamp: ContentHash,
        retain_product: bool,
    ) -> io::Result<ProducedPackage> {
        let ImageInput {
            mut request,
            stamps,
        } = input;
        let stamps = stamps.into_iter().collect();
        let mut inputs = request.inputs.clone();
        // Check in a scratch store so the published image holds only its own
        // reachable pages and body records (no program index or layer markers).
        let store_path = std::mem::take(&mut request.store);
        let scratch = tempfile::tempdir()?;
        request.store = scratch.path().to_owned();
        let mut product = self.check(request, meter)?;
        let Some(library) = product.library.clone() else {
            return Ok(ProducedPackage::Retained(product, None));
        };
        // A partial toolchain image may retain unrelated body diagnostics, but
        // it must never stand in for a package whose constants failed admission.
        if (require_complete && !product.accepted())
            || product.comptime_resource_stop
            || product.diagnostics.iter().any(|r| r.rule == "LANG-20")
        {
            return Ok(ProducedPackage::Retained(product, None));
        }
        let store = Store::cas_artifact(&store_path)?;
        let checked = Store::cas_artifact(scratch.path())?;
        for package in &mut inputs.packages {
            package.sources.clear();
        }
        let authority = product.own_authority(&inputs);
        let mut files = Vec::new();
        let mut sources = Map::default();
        let mut offsets = Map::default();
        let mut test_sources = BTreeSet::new();
        let mut record_file = |file: &FileProduct| -> io::Result<()> {
            if file.test_source {
                test_sources.insert(file.file);
            }
            sources.insert(
                file.file,
                ImageSource {
                    name: file.name.clone(),
                    logical: file.logical.clone(),
                    digest: file.source,
                    text: store.put(&encode(&file.syntax.source)?)?,
                },
            );
            files.push(ImageFile {
                module: file.module,
                names: file.names.clone(),
                row: store.put(&encode(file)?)?,
            });
            for (i, item) in file.syntax.items.iter().enumerate() {
                offsets.insert((file.file, i as u32), item.file_offset);
            }
            Ok(())
        };
        // Adopt only this image's reachable body records from the scratch check store.
        let mut definitions = Map::default();
        if !retain_product && let Some(owned) = Arc::get_mut(&mut product) {
            // Drain ASTs, raw source buffers, and checked bodies as each is
            // staged into the image store so the two copies do not overlap.
            owned.unparsed_sources.clear();
            for file in std::mem::take(&mut owned.files) {
                record_file(file.as_ref())?;
            }
            crate::working_sets::release_unused_pages();
            for (path, body) in std::mem::take(&mut owned.definitions) {
                if body.record != ContentHash::default() {
                    store.adopt(&checked, body.record)?;
                }
                definitions.insert(path, body.record);
            }
            drop((checked, scratch));
            store.commit_image(std::iter::empty())?;
            crate::store::packs::settle::settle_packs();
            crate::working_sets::release_unused_pages();
        } else {
            for file in &product.files {
                record_file(file.as_ref())?;
            }
            for (path, body) in &product.definitions {
                if body.record != ContentHash::default() {
                    store.adopt(&checked, body.record)?;
                }
                definitions.insert(path.clone(), body.record);
            }
            drop((checked, scratch));
            if retain_product && let Some(owned) = Arc::get_mut(&mut product) {
                for body in owned.definitions.values_mut() {
                    if let Some(body) = Arc::get_mut(body) {
                        body.rebind_ir_store(&store);
                    }
                }
            }
        }
        let values = product.constant_values.published();
        let mut anchors = Map::default();
        for (id, header) in product.headers.rows.iter().enumerate() {
            if let Some(header) = header {
                anchors.insert(
                    (header.anchor.1, header.anchor.2),
                    product
                        .index
                        .definition_path(hirsel_core_resolve::DefinitionId(id as u32)),
                );
            }
        }
        let namespace = product.snapshot;
        let indexed = Arc::new(crate::image_index::DiskIndex::new(&store_path)?);
        let reader = Reader::new(namespace, indexed.clone());
        let mut writer = crate::image_index::Writer::new(reader.clone());
        let outward = product.index.outward();
        let index = Arc::new(product.index.publish(&mut writer)?);
        let published_files = writer.cold_table(&files.into())?;
        let published_sources = writer.cold_map(&sources)?;
        drop(sources);
        let published_headers = Arc::new(
            product
                .headers
                .seal(&product.index)?
                .publish(&mut writer, &outward)?,
        );
        let published_anchors = writer.cold_map(&anchors)?;
        drop(anchors);
        let published_offsets = writer.cold_map(&offsets)?;
        drop(offsets);
        let declarations = store.put(&encode(&library.publish(&mut writer, &outward)?)?)?;
        drop(outward);
        let published_definitions = writer.cold_map(&definitions)?;
        drop(definitions);
        let published_columns =
            writer.map(&product.columns.requirements.clone().into_iter().collect())?;
        let published_values = writer.cold_map(&values)?;
        drop(values);
        let published_diagnostics = writer.table(&product.diagnostics.clone().into())?;
        let published_incomplete = writer.table(&product.incomplete.clone().into())?;
        let published_resources = writer.table(&product.resources.clone().into())?;
        let directory = ImageDirectory {
            test_sources,
            compiler: self.compiler.checker().0,
            inputs,
            stamps,
            index,
            files: published_files,
            sources: published_sources,
            headers: published_headers,
            anchors: published_anchors,
            offsets: published_offsets,
            declarations,
            definitions: published_definitions,
            columns: published_columns,
            values: published_values,
            diagnostics: published_diagnostics,
            incomplete: published_incomplete,
            resources: published_resources,
            authority,
        };
        let directory_hash = store.put(&encode(&directory)?)?;
        if !retain_product {
            // Drop the remaining check product and declarations before pack commit.
            drop((product, library, directory));
            crate::working_sets::release_unused_pages();
            let (sections, pages) = writer.finish(&store)?;
            drop(pages);
            let sections_hash = store.put(&sections.encode()?)?;
            let identity = ImageRoot {
                format: package::FORMAT,
                compiler: self.compiler.checker().0,
                directory: directory_hash,
                namespace,
                source_stamp,
                sections: sections_hash,
                imports: None,
            }
            .publish(&store, declarations, &sections.pages)?;
            drop((sections, indexed, reader, store));
            crate::store::packs::settle::settle_packs();
            crate::working_sets::release_unused_pages();
            meter.finish("image publication");
            return Ok(ProducedPackage::OnDisk(identity));
        }
        let (sections, pages) = writer.finish(&store)?;
        let sections_hash = store.put(&sections.encode()?)?;
        let identity = ImageRoot {
            format: package::FORMAT,
            compiler: self.compiler.checker().0,
            directory: directory_hash,
            namespace,
            source_stamp,
            sections: sections_hash,
            imports: None,
        }
        .publish(&store, directory.declarations, &sections.pages)?;
        indexed.publish(identity, sections, pages);
        let image = Arc::new(CoreImage {
            store,
            identity,
            source_stamp,
            directory_hash,
            directory: OnceLock::new(),
            declarations: OnceLock::new(),
            files: Sparse::default(),
            bodies: Sparse::default(),
            indexed,
            reader,
            composition: None,
        });
        let _ = image.directory.set(Arc::new(directory));
        for (i, file) in product.files.iter().enumerate() {
            image
                .files
                .get_or_try_init(i as u64, || Ok(Arc::clone(file)))?;
        }
        let _ = image.declarations.set(library);
        meter.finish("image publication");
        Ok(ProducedPackage::Retained(product, Some(image)))
    }
}

impl CoreImage {
    /// Prepared-library selection only reads the checked root and its package
    /// directory. The installed proofs and native partitions have their own
    /// stores. Never export the verification walk's source, IR or page packs.
    pub(crate) fn publish_prepared_inputs(&self, path: &Path) -> io::Result<()> {
        let inputs = Store::cas_artifact(path)?;
        if inputs.selection("image-root")? == Some(self.identity) {
            return Ok(());
        }
        let records = [self.identity, self.directory_hash];
        for hash in records {
            let bytes = self.store.get(hash)?.ok_or_else(miss)?;
            if inputs.put(&bytes)? != hash {
                return Err(miss());
            }
        }
        inputs.select("image-root", self.identity)?;
        inputs.commit_image(records)
    }
}
