use super::*;
use crate::documents::{Archive, part, xml};
use roxmltree::Node;
use std::collections::{BTreeMap, BTreeSet};

mod ods;
mod opendocument;
mod pptx;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod xlsx_tests;

pub(super) fn read(format: &str, bytes: &[u8], out: &mut Records) -> anyhow::Result<()> {
    let mut archive = Archive::new(Cursor::new(bytes))?;
    ensure!(
        archive.len() <= 512
            && archive
                .decompressed_size()
                .is_some_and(|n| n <= 32 * 1024 * 1024)
            && !archive.has_overlapping_files()?,
        "oversized package"
    );
    let mut names = BTreeSet::new();
    for file in archive.file_names() {
        let file = file?;
        ensure!(names.insert(file.to_string()), "duplicate archive member");
        if file.ends_with("vbaProject.bin")
            || file.contains("/embeddings/")
            || file.contains("/media/")
        {
            out.warn(Warning::UnsupportedPart);
        }
    }
    match format {
        "docx" => crate::documents::docx::read(&mut archive, out)?,
        "xlsx" => crate::documents::xlsx::read(&mut archive, 512, out)?,
        "ods" => ods::read(&mut archive, &names, out)?,
        "pptx" => pptx::read(&mut archive, &names, out)?,
        "odt" | "odp" => opendocument::read(format, &mut archive, &names, out)?,
        _ => anyhow::bail!("unsupported office format"),
    }
    Ok(())
}

impl crate::documents::docx::Output for Records {
    fn paragraph(&mut self, locator: String, text: String) {
        self.text(Method::Office, locator, text);
    }
    fn omitted(&mut self) {
        self.warn(Warning::UnsupportedPart);
    }
    fn full(&self) -> bool {
        self.full
    }
}

impl crate::documents::xlsx::Output for Records {
    fn sheet(&mut self, _: &str) {}
    fn cell(&mut self, sheet: &str, address: &str, value: &str) {
        self.text(
            Method::Table,
            format!("{sheet}!{address}"),
            value.to_owned(),
        );
    }
    fn formula(&mut self, _: &str) {
        self.warn(Warning::SkippedFormula);
    }
    fn end_row(&mut self) {}
    fn omitted(&mut self) {
        self.warn(Warning::UnsupportedPart);
    }
    fn full(&self) -> bool {
        self.full
    }
}
