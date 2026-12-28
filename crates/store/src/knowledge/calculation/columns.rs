//! Keep a column's first-row text distinct from the amount. A coordinate
//! such as C2 is meaningful only within one authenticated table revision.
use super::{
    BTreeMap, BTreeSet, Error, KnowledgeHit, Selection, Serialize, Specification, Uuid, table_cells,
};
use openemployee_domain::calculation::Cell;

#[derive(Serialize)]
pub struct Column {
    pub citation_id: Uuid,
    pub digest: String,
    pub address: String,
    pub offset: usize,
    pub text: String,
    pub decision_id: Option<Uuid>,
}

struct FirstRow<'a> {
    passage: &'a KnowledgeHit,
    cells: Vec<Cell<'a>>,
}

fn source(row: &KnowledgeHit) -> (Uuid, Uuid, i64, Uuid, i64) {
    (
        row.collection_id,
        row.object_id,
        row.revision,
        row.binding,
        row.generation,
    )
}

fn derive(
    inputs: &[Selection],
    rows: &[KnowledgeHit],
    allowed: Option<&[Uuid]>,
) -> BTreeMap<usize, Column> {
    let mut first = BTreeMap::new();
    let mut selected = BTreeMap::new();
    for passage in rows {
        let Some(cells) = table_cells(&passage.locator, &passage.excerpt) else {
            continue;
        };
        if cells[0].address == "A1" {
            if allowed.is_none_or(|ids| ids.contains(&passage.citation_id)) {
                first
                    .entry(source(passage))
                    .and_modify(|value| *value = None)
                    .or_insert(Some(FirstRow { passage, cells }));
            }
        } else {
            selected.insert(passage.citation_id, (passage, cells));
        }
    }
    let mut columns = BTreeMap::new();
    for (index, selection) in inputs.iter().enumerate() {
        let Some((row, cells)) = selected.get(&selection.citation_id) else {
            continue;
        };
        let Some(Some(header)) = first.get(&source(row)) else {
            continue;
        };
        if cells.len() != header.cells.len()
            || row.source_revision != header.passage.source_revision
            || row.origin != header.passage.origin
        {
            continue;
        }
        let Some(position) = cells
            .iter()
            .position(|c| (c.offset..c.offset + c.value.len()).contains(&selection.offset))
        else {
            continue;
        };
        let field = &header.cells[position];
        columns.insert(
            index,
            Column {
                citation_id: header.passage.citation_id,
                digest: header.passage.digest.clone(),
                address: field.address.clone(),
                offset: field.offset,
                text: field.value.to_owned(),
                decision_id: header
                    .passage
                    .precedence
                    .as_ref()
                    .map(|marker| marker.decision_id),
            },
        );
    }
    columns
}

impl Column {
    /// Map candidate positions to row one using the same checks as the review.
    /// Only the rows already selected for this suggestion may be supplied.
    pub fn for_suggestion(inputs: &[Selection], rows: &[KnowledgeHit]) -> BTreeMap<usize, Self> {
        derive(inputs, rows, None)
    }
}

impl Specification {
    /// A suggestion can only pin rows the requester actually supplied.
    pub fn include_columns(&mut self, rows: &[KnowledgeHit]) {
        self.column_rows = Column::for_suggestion(&self.inputs, rows)
            .into_values()
            .map(|c| c.citation_id)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
    }
}

pub(super) fn resolve(
    spec: &Specification,
    rows: &[KnowledgeHit],
) -> Result<BTreeMap<usize, Column>, Error> {
    if spec.column_rows.is_empty() {
        return Ok(BTreeMap::new());
    }
    let columns = derive(&spec.inputs, rows, Some(&spec.column_rows));
    let used = columns
        .values()
        .map(|c| c.citation_id)
        .collect::<BTreeSet<_>>();
    if used.len() != spec.column_rows.len() {
        return Err(Error::Invalid(
            "column context must match the selected table and revision",
        ));
    }
    Ok(columns)
}
