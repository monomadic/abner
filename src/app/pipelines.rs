//! File > Restore Original Pipeline… and File > Save Pipeline…: the app's
//! side of `crate::pipeline`. Each loaded clip's embedded document is read
//! once on a worker (`PipelineState::tags`); the menu item is offered while
//! the focused clip has one. Restoring puts the pipeline back on the
//! original (found and opened by the runner, which owns the panels):
//! the Process chain with its settings and masks, the timeline's kept clips,
//! crops, segment pipelines and chapters, and the Export page's output
//! settings. Saving writes the current state as a `.abner-pipeline` without
//! rendering anything.
use super::*;
use crate::pipeline::Document;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(crate) struct PipelineState {
    /// Each clip path's document: `None` once read and there is none.
    tags: HashMap<PathBuf, Option<Document>>,
    reading: Vec<(PathBuf, Job<Option<Document>>)>,
    save: Option<Job<Result<PathBuf, String>>>,
}

impl App {
    /// Start reading the tag of every clip not read yet, and collect what landed.
    pub(super) fn poll_pipelines(&mut self) {
        for v in &self.videos {
            let p = &v.info.path;
            if !self.pipelines.tags.contains_key(p) && !self.pipelines.reading.iter().any(|(q, _)| q == p) {
                let path = p.clone();
                let job = Job::spawn(&self.wake, move |_| match crate::pipeline::read_embedded(&path) {
                    Ok(doc) => doc,
                    Err(e) => { log::warn!("{}: pipeline tag: {e:#}", path.display()); None }
                });
                self.pipelines.reading.push((p.clone(), job));
            }
        }
        let mut i = 0;
        while i < self.pipelines.reading.len() {
            match self.pipelines.reading[i].1.poll() {
                crate::job::Poll::Pending => i += 1,
                crate::job::Poll::Ready(doc) => {
                    let (path, _) = self.pipelines.reading.swap_remove(i);
                    self.pipelines.tags.insert(path, doc);
                }
                crate::job::Poll::Gone => {
                    let (path, _) = self.pipelines.reading.swap_remove(i);
                    self.pipelines.tags.insert(path, None);
                }
            }
        }
        match crate::job::take(&mut self.pipelines.save) {
            Some(Some(Ok(path))) => self.notify(format!("Saved {}", path.display())),
            Some(Some(Err(e))) => self.alert(format!("Could not save pipeline: {e}")),
            Some(None) => self.alert("Could not save pipeline: worker stopped".into()),
            None => {}
        }
    }

    /// The focused clip's recorded pipeline, once read.
    pub(crate) fn focused_pipeline(&self) -> Option<&Document> {
        let v = self.videos.get(self.active)?;
        self.pipelines.tags.get(&v.info.path)?.as_ref()
    }

    /// File > Restore Original Pipeline… is offered.
    pub(crate) fn can_restore_pipeline(&self) -> bool {
        self.editor.is_none() && self.focused_pipeline().is_some()
    }

    pub(super) fn restore_pipeline_menu(&mut self) {
        let Some(doc) = self.focused_pipeline().cloned() else { return };
        let from = self.videos[self.active].info.path.clone();
        self.cmds.push(Cmd::RestorePipeline(Box::new(doc), Some(from)));
    }

    /// File > Save Pipeline…: ask where, beside the focused clip.
    pub(super) fn save_pipeline_menu(&mut self) {
        let Some(v) = self.videos.get(self.active) else { return };
        let mut name = v.info.path.file_stem().unwrap_or_default().to_os_string();
        name.push(format!(".{}", crate::pipeline::EXTENSION));
        self.cmds.push(Cmd::SavePipeline(v.info.path.with_file_name(name)));
    }

    /// File > Save Package…: ask where, beside the focused clip.
    pub(super) fn save_package_menu(&mut self) {
        let Some(v) = self.videos.get(self.active) else { return };
        let mut name = v.info.path.file_stem().unwrap_or_default().to_os_string();
        name.push(format!(".{}", crate::package::EXTENSION));
        self.cmds.push(Cmd::SavePackage(v.info.path.with_file_name(name)));
    }

    /// Write the current pipeline, its original and its masks as one
    /// `.abner-package`, on a worker (it hashes and copies the original).
    pub(crate) fn save_package_to(&mut self, path: PathBuf) {
        let Some(mut recipe) = self.current_recipe() else { return };
        recipe.dest = path.clone();
        let info = self.videos[self.active].info.clone();
        let registry = self.processors.export_setup().0;
        self.notify(format!("Packaging {}…", path.display()));
        self.pipelines.save = Some(Job::spawn(&self.wake, move |_| {
            let doc = {
                let registry = registry.lock().map_err(|_| "processor registry poisoned".to_owned())?;
                let mut doc = Document::for_recipe(&recipe, Some(&info), Some(&registry)).map_err(|e| format!("{e:#}"))?;
                doc.output = None;
                doc
            };
            let notes = crate::package::write(&path, &doc).map_err(|e| format!("{e:#}"))?;
            for n in notes { log::warn!("{}: {n}", path.display()); }
            Ok(path)
        }));
    }

    /// The Export the Export page would run on the focused clip now.
    pub(crate) fn current_recipe(&self) -> Option<crate::encode_recovery::Recipe> {
        let video = self.videos.get(self.active)?;
        let info = &video.info;
        let cut = self.cut.as_ref().filter(|_| self.cut_video == self.active);
        let mut inputs = self.processors.job_inputs();
        inputs.crops = self.crop_schedule();
        if let Some(c) = cut { inputs.pipelines = c.pipelines().to_vec(); }
        let keeps = cut.map(|c| c.keeps()).unwrap_or_else(|| vec![(0., info.duration)]);
        let chapters = cut.filter(|c| c.chapters_edited || !c.scanning()).map(|c| c.chapters.clone());
        let (_, chain) = self.processors.export_setup();
        let export = self.export_page.export_for(keeps, chapters, inputs, chain);
        let mut dest = info.path.with_extension(export.container_extension());
        if dest == info.path { dest = info.path.with_extension(format!("export.{}", export.container_extension())); }
        crate::encode_recovery::Recipe::new(&info.path, &dest, crate::encode_recovery::Operation::Export(export)).ok()
    }

    /// Write the current pipeline to `path` on a worker (it hashes the source).
    pub(crate) fn save_pipeline_to(&mut self, path: PathBuf) {
        let Some(mut recipe) = self.current_recipe() else { return };
        recipe.dest = path.clone();
        let info = self.videos[self.active].info.clone();
        let registry = self.processors.export_setup().0;
        self.notify(format!("Saving pipeline {}…", path.display()));
        self.pipelines.save = Some(Job::spawn(&self.wake, move |_| {
            let registry = registry.lock().map_err(|_| "processor registry poisoned".to_owned())?;
            let mut doc = Document::for_recipe(&recipe, Some(&info), Some(&registry)).map_err(|e| format!("{e:#}"))?;
            // Nothing was rendered: there is no output to name.
            doc.output = None;
            doc.save(&path).map_err(|e| format!("{e:#}"))?;
            Ok(path)
        }));
    }

    /// Put `doc` (one step, already flattened) back on the clip in `slot`,
    /// which is its source. Returns what differs or could not be restored.
    pub(crate) fn apply_pipeline(&mut self, slot: usize, doc: &Document) -> Vec<String> {
        let Some(export) = doc.export() else { return vec!["This pipeline's step cannot be restored.".into()] };
        if slot >= self.videos.len() { return vec!["The original is not open.".into()]; }
        let registry = self.processors.export_setup().0;
        let mut notes = registry.lock().map(|r| doc.mismatches(&r)).unwrap_or_default();
        self.finish_editor(false);
        self.select(slot);
        let info = self.videos[slot].info.clone();
        self.processors.input_owner(self.videos[slot].spatial_id);
        for id in self.processors.restore_chain(&export.chain, export.inputs.bindings.clone()) {
            if !notes.iter().any(|n| n.contains(&format!("({id})")) || n.ends_with(&id)) {
                notes.push(format!("Missing processor: {id}"));
            }
        }
        let whole = export.keeps.len() == 1 && export.keeps[0].0 <= 1e-3 && export.keeps[0].1 >= info.duration - 1e-3;
        let timeline = !whole || !export.inputs.crops.is_empty() || !export.inputs.pipelines.is_empty() || export.chapters.is_some();
        if timeline {
            if self.cut_video != slot || self.cut.as_ref().is_none_or(|c| c.path != info.path) {
                self.cut_video = slot;
                self.cut = Some(Cut::open(&info.path, info.duration, self.wake.clone()));
            }
            if let Some(cut) = &mut self.cut {
                cut.restore(&export.keeps, &export.inputs.crops, &export.inputs.pipelines, export.chapters.as_deref());
            }
        }
        if (doc.source.duration - info.duration).abs() > 0.05 && doc.source.duration > 0. {
            notes.push(format!("The original ran {:.2} s; this file runs {:.2} s", doc.source.duration, info.duration));
        }
        self.export_page.reset_source(&info);
        self.export_page.restore_output(&export);
        let page = if !export.chain.is_empty() { WorkspacePage::Process }
            else if timeline { WorkspacePage::Timeline } else { WorkspacePage::Export };
        self.select_workspace_mode(page);
        let steps = export.chain.len();
        self.notify(format!("Restored the pipeline onto {}{}", doc.source.name,
            if steps > 0 { format!(" · {steps} processor{}", if steps == 1 { "" } else { "s" }) } else { String::new() }));
        notes
    }

    /// The slot holding `path`, if it is open.
    pub(crate) fn slot_of(&self, path: &Path) -> Option<usize> {
        self.videos.iter().position(|v| same_file::is_same_file(&v.info.path, path).unwrap_or(false))
    }
}
