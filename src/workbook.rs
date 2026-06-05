use std::{
    any::Any,
    collections::HashMap,
    fmt::Write as _,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context as _, Result, bail};
use formualizer_workbook::{LiteralValue, Workbook as FormulaWorkbook};
use serde::Serialize;

#[derive(Debug, Clone)]
pub(crate) struct WorkbookData {
    path: PathBuf,
    sheets: Vec<SheetData>,
}

#[derive(Debug, Clone)]
pub(crate) struct SheetData {
    name: String,
    source: Arc<dyn SheetSource>,
    freeze: SheetFreeze,
    merges: SheetMerges,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SheetFreeze {
    pub(crate) rows: usize,
    pub(crate) columns: usize,
}

/// Merged-cell regions for a sheet. The top-left cell of each region is the
/// "anchor" that carries the content; the remaining cells are "covered".
#[derive(Debug, Clone, Default)]
pub(crate) struct SheetMerges {
    regions: Vec<CellRange>,
    by_cell: HashMap<(usize, usize), usize>,
}

impl SheetMerges {
    pub(crate) fn from_ranges(ranges: impl IntoIterator<Item = CellRange>) -> Self {
        let mut regions: Vec<CellRange> = Vec::new();
        let mut by_cell: HashMap<(usize, usize), usize> = HashMap::new();
        for range in ranges {
            let range = range.normalized();
            // A 1x1 "merge" is meaningless; ignore it.
            if range.start == range.end {
                continue;
            }
            let ix = regions.len();
            for row in range.start.row..=range.end.row {
                for col in range.start.col..=range.end.col {
                    // First region wins on the rare overlap.
                    by_cell.entry((row, col)).or_insert(ix);
                }
            }
            regions.push(range);
        }
        Self { regions, by_cell }
    }

    pub(crate) fn regions(&self) -> &[CellRange] {
        &self.regions
    }

    /// The full region anchored at `(row, col)`, or `None` unless `(row, col)`
    /// is a top-left anchor.
    pub(crate) fn anchor_at(&self, row: usize, col: usize) -> Option<CellRange> {
        let range = self.region_at(row, col)?;
        (range.start.row == row && range.start.col == col).then_some(range)
    }

    /// The anchor coord covering `(row, col)`, or `None` unless `(row, col)`
    /// is a non-anchor covered cell.
    pub(crate) fn covered_anchor(&self, row: usize, col: usize) -> Option<CellCoord> {
        let range = self.region_at(row, col)?;
        if range.start.row == row && range.start.col == col {
            None
        } else {
            Some(range.start)
        }
    }

    /// Any merge region containing `(row, col)`, anchor or covered.
    pub(crate) fn region_at(&self, row: usize, col: usize) -> Option<CellRange> {
        self.by_cell.get(&(row, col)).map(|&ix| self.regions[ix])
    }
}

#[derive(Debug, Clone)]
struct EagerSheetSource {
    rows: Vec<Vec<CellData>>,
    column_widths: Vec<f32>,
    row_heights: Vec<f32>,
    default_column_width: f32,
    default_row_height: f32,
    row_count: usize,
    col_count: usize,
}

#[derive(Debug, Clone)]
pub(crate) enum SheetRowLayout {
    Uniform { row_count: usize, height: f32 },
    Explicit { heights: Vec<f32> },
}

pub(crate) trait SheetSource: Any + Send + Sync + std::fmt::Debug {
    fn as_any_mut(&mut self) -> &mut dyn Any;
    fn row_count(&self) -> usize;
    fn col_count(&self) -> usize;
    fn cell_data(&self, row: usize, col: usize) -> CellData;
    fn column_width(&self, col: usize) -> f32;
    fn row_height(&self, row: usize) -> f32;
    fn row_layout(&self) -> SheetRowLayout;
    fn is_fully_loaded(&self) -> bool;
    fn supports_full_range_operations(&self) -> bool;
    fn preload_initial_display_data(&self) -> Result<()> {
        Ok(())
    }

    /// Numeric summary over `range` using only data already resident in memory,
    /// never triggering lazy loading. Returns `None` for always-loaded sources,
    /// so callers fall back to the full scan. `selected_cells` is left at zero;
    /// the caller fills it from the (cheap) range size.
    fn loaded_numeric_summary(&self, _range: CellRange) -> Option<SelectionSummary> {
        None
    }
}

impl WorkbookData {
    pub(crate) fn new(path: PathBuf, sheets: Vec<SheetData>) -> Self {
        Self { path, sheets }
    }

    pub(crate) fn placeholder() -> Self {
        Self::new(
            PathBuf::from("spreadsheet"),
            vec![SheetData::new(
                None,
                Vec::new(),
                Vec::new(),
                Vec::new(),
                DEFAULT_COLUMN_WIDTH,
                DEFAULT_ROW_HEIGHT,
            )],
        )
    }

    pub(crate) fn sheet_count(&self) -> usize {
        self.sheets.len()
    }

    pub(crate) fn sheet(&self, sheet_ix: usize) -> &SheetData {
        self.sheets
            .get(sheet_ix)
            .or_else(|| self.sheets.first())
            .expect("workbook should contain at least one sheet")
    }

    pub(crate) fn sheet_name(&self, sheet_ix: usize) -> &str {
        self.sheet(sheet_ix).name()
    }

    pub(crate) fn sheet_names(&self) -> impl Iterator<Item = &str> {
        self.sheets.iter().map(SheetData::name)
    }

    pub(crate) fn preload_initial_display_data(&self) -> Result<()> {
        for sheet in &self.sheets {
            sheet.preload_initial_display_data()?;
        }

        Ok(())
    }

    pub(crate) fn sheet_index(&self, sheet: &str) -> Option<usize> {
        self.sheets
            .iter()
            .position(|candidate| candidate.name() == sheet)
            .or_else(|| {
                sheet
                    .parse::<usize>()
                    .ok()
                    .and_then(|sheet_ix| sheet_ix.checked_sub(1))
                    .filter(|sheet_ix| *sheet_ix < self.sheet_count())
            })
    }

    #[cfg(test)]
    pub(crate) fn row_count(&self) -> usize {
        self.sheet(0).row_count()
    }

    #[cfg(test)]
    pub(crate) fn col_count(&self) -> usize {
        self.sheet(0).col_count()
    }

    #[cfg(test)]
    pub(crate) fn cell(&self, row: usize, col: usize) -> String {
        self.sheet(0).cell(row, col)
    }

    #[cfg(test)]
    pub(crate) fn cell_data(&self, row: usize, col: usize) -> CellData {
        self.sheet(0).cell_data(row, col)
    }

    #[cfg(test)]
    pub(crate) fn column_width(&self, col: usize) -> f32 {
        self.sheet(0).column_width(col)
    }

    #[cfg(test)]
    pub(crate) fn row_height(&self, row: usize) -> f32 {
        self.sheet(0).row_height(row)
    }

    #[cfg(test)]
    pub(crate) fn sheet_height(&self) -> f32 {
        self.sheet(0).sheet_height()
    }

    pub(crate) fn display_name(&self) -> String {
        self.path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("spreadsheet")
            .to_owned()
    }

    pub(crate) fn formula_audits(&self, sheet_ix: Option<usize>) -> Result<Vec<FormulaAudit>> {
        let sheet_indices = sheet_ix.map_or_else(
            || (0..self.sheet_count()).collect(),
            |sheet_ix| vec![sheet_ix],
        );
        let mut workbook = build_formula_workbook(&self.sheets, FormulaWorkbookMode::AllFormulas)?;
        workbook.prepare_graph_all()?;

        sheet_indices
            .into_iter()
            .map(|sheet_ix| self.formula_audit_for_sheet(sheet_ix, &mut workbook))
            .collect()
    }

    fn formula_audit_for_sheet(
        &self,
        sheet_ix: usize,
        workbook: &mut FormulaWorkbook,
    ) -> Result<FormulaAudit> {
        let sheet = self.sheet(sheet_ix);
        let mut audit = FormulaAudit {
            sheet: sheet.name.clone(),
            ..Default::default()
        };

        for row_ix in 0..sheet.row_count() {
            for col_ix in 0..sheet.col_count() {
                let cell = sheet.cell_data(row_ix, col_ix);
                let Some(formula) = cell
                    .formula
                    .as_deref()
                    .filter(|formula| !formula.is_empty())
                else {
                    continue;
                };

                if cell.formula_value_was_uncached {
                    audit.uncached_values += 1;
                    continue;
                }

                let calculated_value =
                    match workbook.evaluate_cell(&sheet.name, coord(row_ix)?, coord(col_ix)?) {
                        Ok(value) => {
                            formula_value_to_cell_value(value, cell.display_format.as_ref())
                                .map_or_else(
                                    || "<unsupported value>".to_owned(),
                                    |(display_value, _)| display_value,
                                )
                        }
                        Err(error) => format!("<error: {error}>"),
                    };

                if calculated_value == cell.value {
                    audit.cached_matches += 1;
                } else {
                    audit.inconsistencies.push(FormulaInconsistency {
                        cell: cell_label(row_ix, col_ix),
                        formula: formula.to_owned(),
                        cached_value: cell.value,
                        calculated_value,
                    });
                }
            }
        }

        Ok(audit)
    }
}

impl SheetData {
    fn new(
        sheet_name: Option<String>,
        rows: Vec<Vec<CellData>>,
        column_widths: Vec<f32>,
        row_heights: Vec<f32>,
        default_column_width: f32,
        default_row_height: f32,
    ) -> Self {
        Self::new_with_row_mode(
            sheet_name,
            rows,
            column_widths,
            row_heights,
            default_column_width,
            default_row_height,
            EagerRowHeightMode::Auto,
        )
    }

    fn new_with_row_mode(
        sheet_name: Option<String>,
        rows: Vec<Vec<CellData>>,
        column_widths: Vec<f32>,
        row_heights: Vec<f32>,
        default_column_width: f32,
        default_row_height: f32,
        row_height_mode: EagerRowHeightMode,
    ) -> Self {
        Self::new_with_freeze(
            sheet_name,
            rows,
            column_widths,
            row_heights,
            default_column_width,
            default_row_height,
            row_height_mode,
            SheetFreeze::default(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn new_with_freeze(
        sheet_name: Option<String>,
        rows: Vec<Vec<CellData>>,
        column_widths: Vec<f32>,
        row_heights: Vec<f32>,
        default_column_width: f32,
        default_row_height: f32,
        row_height_mode: EagerRowHeightMode,
        freeze: SheetFreeze,
    ) -> Self {
        let name = sheet_name.unwrap_or_else(|| "Sheet1".to_owned());
        let source = EagerSheetSource::new(
            rows,
            column_widths,
            row_heights,
            default_column_width,
            default_row_height,
            row_height_mode,
        );

        Self {
            name,
            source: Arc::new(source),
            freeze,
            merges: SheetMerges::default(),
        }
    }

    pub(crate) fn from_eager_with_freeze(
        sheet_name: Option<String>,
        rows: Vec<Vec<CellData>>,
        column_widths: Vec<f32>,
        row_heights: Vec<f32>,
        default_column_width: f32,
        default_row_height: f32,
        freeze: SheetFreeze,
    ) -> Self {
        Self::new_with_freeze(
            sheet_name,
            rows,
            column_widths,
            row_heights,
            default_column_width,
            default_row_height,
            EagerRowHeightMode::Auto,
            freeze,
        )
    }

    pub(crate) fn from_source_with_freeze(
        sheet_name: Option<String>,
        source: impl SheetSource + 'static,
        freeze: SheetFreeze,
    ) -> Self {
        Self {
            name: sheet_name.unwrap_or_else(|| "Sheet1".to_owned()),
            source: Arc::new(source),
            freeze,
            merges: SheetMerges::default(),
        }
    }

    /// Attach merged-cell regions (only xlsx supplies these).
    pub(crate) fn with_merges(mut self, merges: SheetMerges) -> Self {
        self.merges = merges;
        self
    }

    pub(crate) fn merges(&self) -> &SheetMerges {
        &self.merges
    }

    fn eager_source_mut(&mut self) -> Option<&mut EagerSheetSource> {
        Arc::get_mut(&mut self.source)?
            .as_any_mut()
            .downcast_mut::<EagerSheetSource>()
    }

    pub(crate) fn row_layout(&self) -> SheetRowLayout {
        self.source.row_layout()
    }

    pub(crate) fn freeze(&self) -> SheetFreeze {
        self.freeze
    }

    pub(crate) fn is_fully_loaded(&self) -> bool {
        self.source.is_fully_loaded()
    }

    pub(crate) fn supports_full_range_operations(&self) -> bool {
        self.source.supports_full_range_operations()
    }

    fn preload_initial_display_data(&self) -> Result<()> {
        self.source.preload_initial_display_data()
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn row_count(&self) -> usize {
        self.source.row_count()
    }

    pub(crate) fn col_count(&self) -> usize {
        self.source.col_count()
    }

    #[cfg(test)]
    pub(crate) fn cell(&self, row: usize, col: usize) -> String {
        self.cell_data(row, col).value
    }

    pub(crate) fn cell_data(&self, row: usize, col: usize) -> CellData {
        self.source.cell_data(row, col)
    }

    pub(crate) fn column_width(&self, col: usize) -> f32 {
        self.source.column_width(col)
    }

    pub(crate) fn row_height(&self, row: usize) -> f32 {
        self.source.row_height(row)
    }

    #[cfg(test)]
    pub(crate) fn sheet_height(&self) -> f32 {
        match self.row_layout() {
            SheetRowLayout::Uniform { row_count, height } => row_count as f32 * height,
            SheetRowLayout::Explicit { heights } => heights.into_iter().sum(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum EagerRowHeightMode {
    Auto,
}

impl EagerSheetSource {
    fn new(
        rows: Vec<Vec<CellData>>,
        column_widths: Vec<f32>,
        row_heights: Vec<f32>,
        default_column_width: f32,
        default_row_height: f32,
        row_height_mode: EagerRowHeightMode,
    ) -> Self {
        let row_count = rows.len();
        let col_count = rows.iter().map(Vec::len).max().unwrap_or(0);
        let row_heights = match row_height_mode {
            EagerRowHeightMode::Auto => display_row_heights(
                &rows,
                row_heights,
                &column_widths,
                default_column_width,
                default_row_height,
                row_count,
            ),
        };

        Self {
            rows,
            column_widths,
            row_heights,
            default_column_width,
            default_row_height,
            row_count,
            col_count,
        }
    }
}

impl SheetSource for EagerSheetSource {
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn row_count(&self) -> usize {
        self.row_count
    }

    fn col_count(&self) -> usize {
        self.col_count
    }

    fn cell_data(&self, row: usize, col: usize) -> CellData {
        self.rows
            .get(row)
            .and_then(|columns| columns.get(col))
            .cloned()
            .unwrap_or_default()
    }

    fn column_width(&self, col: usize) -> f32 {
        self.column_widths
            .get(col)
            .copied()
            .filter(|width| *width > 0.0)
            .unwrap_or(self.default_column_width)
    }

    fn row_height(&self, row: usize) -> f32 {
        self.row_heights
            .get(row)
            .copied()
            .filter(|height| *height > 0.0)
            .unwrap_or(self.default_row_height)
    }

    fn row_layout(&self) -> SheetRowLayout {
        if self.row_heights.is_empty()
            || self
                .row_heights
                .iter()
                .all(|height| (*height - self.default_row_height).abs() < f32::EPSILON)
        {
            SheetRowLayout::Uniform {
                row_count: self.row_count,
                height: self.default_row_height,
            }
        } else {
            SheetRowLayout::Explicit {
                heights: (0..self.row_count)
                    .map(|row_ix| self.row_height(row_ix))
                    .collect(),
            }
        }
    }

    fn is_fully_loaded(&self) -> bool {
        true
    }

    fn supports_full_range_operations(&self) -> bool {
        true
    }
}

impl SheetData {
    fn has_missing_formula_values(&self) -> bool {
        (0..self.row_count()).any(|row_ix| {
            (0..self.col_count()).any(|col_ix| {
                let cell = self.cell_data(row_ix, col_ix);
                cell.value.is_empty()
                    && cell
                        .formula
                        .as_deref()
                        .is_some_and(|formula| !formula.is_empty())
            })
        })
    }

    pub(crate) fn inspect(&self) -> InspectedSheet {
        debug_assert!(self.is_fully_loaded() || self.supports_full_range_operations());
        let row_count = self.row_count();
        let col_count = self.col_count();
        let mut cells = Vec::with_capacity(row_count * col_count);

        for row_ix in 0..row_count {
            for col_ix in 0..col_count {
                let cell = self.cell_data(row_ix, col_ix);
                cells.push(InspectedCell {
                    x: column_name(col_ix),
                    y: row_ix + 1,
                    display_value: cell.value,
                    fg: color_hex(cell.style.text_color.unwrap_or(0x20_21_24)),
                    bg: color_hex(cell.style.background_color.unwrap_or(0xff_ff_ff)),
                    bold: cell.style.bold,
                    width: round2(self.column_width(col_ix)),
                    height: round2(self.row_height(row_ix)),
                });
            }
        }

        InspectedSheet {
            sheet: self.name.clone(),
            rows: row_count,
            cols: col_count,
            cells,
        }
    }

    pub(crate) fn summary_for_range(&self, range: CellRange) -> SelectionSummary {
        debug_assert!(self.supports_full_range_operations());
        let mut summary = SelectionSummary {
            selected_cells: range.cell_count(),
            ..Default::default()
        };

        let range = range.normalized();
        if !self.is_fully_loaded()
            && let Some(loaded) = self.source.loaded_numeric_summary(range)
        {
            return SelectionSummary {
                selected_cells: summary.selected_cells,
                ..loaded
            };
        }

        for row_ix in range.start.row..=range.end.row {
            for col_ix in range.start.col..=range.end.col {
                if let Some(value) = self.numeric_value(row_ix, col_ix) {
                    summary.numeric_cells += 1;
                    summary.sum += value;
                    summary.min = Some(summary.min.map_or(value, |min| min.min(value)));
                    summary.max = Some(summary.max.map_or(value, |max| max.max(value)));
                }
            }
        }

        summary
    }

    /// Aggregate `summary_for_range` across multiple ranges, deduplicating
    /// overlapping cells so each is counted exactly once. Falls back to the
    /// single-range fast path when there's only one range so the precomputed
    /// summary for lazy sheets keeps working.
    pub(crate) fn summary_for_ranges(&self, ranges: &[CellRange]) -> SelectionSummary {
        if ranges.is_empty() {
            return SelectionSummary::default();
        }
        if ranges.len() == 1 {
            return self.summary_for_range(ranges[0]);
        }

        debug_assert!(self.supports_full_range_operations());
        let mut summary = SelectionSummary::default();
        let mut seen = std::collections::HashSet::new();
        for range in ranges {
            let range = range.normalized();
            for row_ix in range.start.row..=range.end.row {
                for col_ix in range.start.col..=range.end.col {
                    if !seen.insert((row_ix, col_ix)) {
                        continue;
                    }
                    summary.selected_cells += 1;
                    if let Some(value) = self.numeric_value(row_ix, col_ix) {
                        summary.numeric_cells += 1;
                        summary.sum += value;
                        summary.min = Some(summary.min.map_or(value, |min| min.min(value)));
                        summary.max = Some(summary.max.map_or(value, |max| max.max(value)));
                    }
                }
            }
        }
        summary
    }

    /// Multi-range counterpart of `common_numeric_format_in_range`. Returns
    /// `None` if any numeric cell across the deduplicated union has a
    /// different (or missing) format.
    pub(crate) fn common_numeric_format_in_ranges(
        &self,
        ranges: &[CellRange],
    ) -> Option<CellDisplayFormat> {
        if !self.is_fully_loaded() || ranges.is_empty() {
            return None;
        }
        if ranges.len() == 1 {
            return self.common_numeric_format_in_range(ranges[0]);
        }

        let mut shared: Option<CellDisplayFormat> = None;
        let mut seen = std::collections::HashSet::new();
        for range in ranges {
            let range = range.normalized();
            for row_ix in range.start.row..=range.end.row {
                for col_ix in range.start.col..=range.end.col {
                    if !seen.insert((row_ix, col_ix)) {
                        continue;
                    }
                    if self.numeric_value(row_ix, col_ix).is_none() {
                        continue;
                    }
                    let cell = self.cell_data(row_ix, col_ix);
                    let format = cell.display_format?;
                    match &shared {
                        Some(existing) if existing != &format => return None,
                        Some(_) => {}
                        None => shared = Some(format),
                    }
                }
            }
        }
        shared
    }

    /// Display format shared by every numeric cell in `range`. Returns `None`
    /// if the cells disagree, none are numeric, or the sheet isn't fully loaded
    /// (in which case we don't have per-cell formats without forcing a load).
    pub(crate) fn common_numeric_format_in_range(
        &self,
        range: CellRange,
    ) -> Option<CellDisplayFormat> {
        if !self.is_fully_loaded() {
            return None;
        }

        let range = range.normalized();
        let mut shared: Option<CellDisplayFormat> = None;
        for row_ix in range.start.row..=range.end.row {
            for col_ix in range.start.col..=range.end.col {
                if self.numeric_value(row_ix, col_ix).is_none() {
                    continue;
                }
                let cell = self.cell_data(row_ix, col_ix);
                let format = cell.display_format?;
                match &shared {
                    Some(existing) if existing != &format => return None,
                    Some(_) => {}
                    None => shared = Some(format),
                }
            }
        }
        shared
    }

    pub(crate) fn range_to_tsv(&self, range: CellRange) -> String {
        debug_assert!(self.supports_full_range_operations());
        let range = range.normalized();
        if range.start == range.end {
            return self.cell_data(range.start.row, range.start.col).value;
        }

        let mut output = String::new();

        for row_ix in range.start.row..=range.end.row {
            if row_ix > range.start.row {
                output.push('\n');
            }

            for col_ix in range.start.col..=range.end.col {
                if col_ix > range.start.col {
                    output.push('\t');
                }

                append_clipboard_cell(&mut output, &self.cell_data(row_ix, col_ix).value);
            }
        }

        output
    }

    pub(crate) fn range_to_html(&self, range: CellRange) -> String {
        debug_assert!(self.supports_full_range_operations());
        let range = range.normalized();
        let mut output = String::new();
        output.push_str(
            r#"<html><head><meta charset="utf-8"></head><body><table cellspacing="0" cellpadding="0" style="border-collapse:collapse;">"#,
        );

        for row_ix in range.start.row..=range.end.row {
            write!(
                output,
                r#"<tr style="height:{:.2}px;">"#,
                self.row_height(row_ix)
            )
            .expect("writing to String should not fail");

            for col_ix in range.start.col..=range.end.col {
                let cell = self.cell_data(row_ix, col_ix);
                write!(
                    output,
                    r#"<td style="{}">"#,
                    clipboard_html_cell_style(
                        &cell,
                        self.column_width(col_ix),
                        self.row_height(row_ix)
                    )
                )
                .expect("writing to String should not fail");
                append_html_text(&mut output, &cell.value);
                output.push_str("</td>");
            }

            output.push_str("</tr>");
        }

        output.push_str("</table></body></html>");
        output
    }

    pub(crate) fn to_pretty_xml(&self) -> String {
        debug_assert!(self.supports_full_range_operations());
        let mut output = String::new();
        output.push_str("<sheet name=\"");
        append_xml_attr(&mut output, &self.name);
        output.push_str("\">\n");

        for row_ix in 0..self.row_count() {
            let row_tag = format!("row_{}", row_ix + 1);
            output.push_str("  <");
            output.push_str(&row_tag);
            output.push_str(">\n");

            for col_ix in 0..self.col_count() {
                let cell = self.cell_data(row_ix, col_ix);
                let col_tag = column_name(col_ix).to_ascii_lowercase();

                output.push_str("    <");
                output.push_str(&col_tag);
                if let Some(formula) = cell
                    .formula
                    .as_deref()
                    .filter(|formula| !formula.is_empty())
                {
                    output.push_str(" formula=\"");
                    append_xml_attr(&mut output, formula.strip_prefix('=').unwrap_or(formula));
                    output.push('"');
                }
                output.push('>');
                append_xml_text(&mut output, &cell.value);
                output.push_str("</");
                output.push_str(&col_tag);
                output.push_str(">\n");
            }

            output.push_str("  </");
            output.push_str(&row_tag);
            output.push_str(">\n");
        }

        output.push_str("</sheet>");
        output
    }

    fn numeric_value(&self, row: usize, col: usize) -> Option<f64> {
        match self.cell_data(row, col).raw_value {
            CellRawValue::Number(value) => Some(value),
            _ => None,
        }
    }
}

fn append_clipboard_cell(output: &mut String, value: &str) {
    for ch in value.chars() {
        match ch {
            '\t' | '\n' | '\r' => output.push(' '),
            _ => output.push(ch),
        }
    }
}

fn clipboard_html_cell_style(cell: &CellData, width: f32, height: f32) -> String {
    let font_weight = if cell.style.bold { "bold" } else { "normal" };
    format!(
        concat!(
            "border:1px solid #d9d9d9;",
            "padding:2px 8px;",
            "min-width:{:.2}px;",
            "width:{:.2}px;",
            "height:{:.2}px;",
            "color:#{};",
            "background-color:#{};",
            "font-weight:{};",
            "font-family:Arial,sans-serif;",
            "font-size:13px;",
            "white-space:pre-wrap;"
        ),
        width,
        width,
        height,
        css_color(cell.style.text_color.unwrap_or(0x20_21_24)),
        css_color(cell.style.background_color.unwrap_or(0xff_ff_ff)),
        font_weight,
    )
}

fn append_html_text(output: &mut String, value: &str) {
    for ch in value.chars() {
        match ch {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' => output.push_str("&quot;"),
            '\'' => output.push_str("&#39;"),
            _ => output.push(ch),
        }
    }
}

fn append_xml_text(output: &mut String, value: &str) {
    for ch in value.chars() {
        match ch {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            _ => output.push(ch),
        }
    }
}

fn append_xml_attr(output: &mut String, value: &str) {
    for ch in value.chars() {
        match ch {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' => output.push_str("&quot;"),
            _ => output.push(ch),
        }
    }
}

fn display_row_heights(
    rows: &[Vec<CellData>],
    mut row_heights: Vec<f32>,
    column_widths: &[f32],
    default_column_width: f32,
    default_row_height: f32,
    row_count: usize,
) -> Vec<f32> {
    row_heights.resize(row_count, 0.0);

    for (row_ix, row_height) in row_heights.iter_mut().enumerate() {
        if *row_height <= 0.0 {
            *row_height = rows.get(row_ix).map_or(default_row_height, |row| {
                auto_row_height(row, column_widths, default_column_width, default_row_height)
            });
        }
    }

    row_heights
}

fn auto_row_height(
    row: &[CellData],
    column_widths: &[f32],
    default_column_width: f32,
    default_row_height: f32,
) -> f32 {
    let line_count = row
        .iter()
        .enumerate()
        .map(|(col_ix, cell)| {
            let width = column_widths
                .get(col_ix)
                .copied()
                .filter(|width| *width > 0.0)
                .unwrap_or(default_column_width);
            estimated_cell_line_count(cell, width)
        })
        .max()
        .unwrap_or(1);

    if line_count <= 1 {
        return default_row_height;
    }

    let line_height = (default_row_height - 4.0).max(14.0);
    default_row_height + ((line_count - 1) as f32 * line_height)
}

fn estimated_cell_line_count(cell: &CellData, width: f32) -> usize {
    if cell.value.is_empty() {
        return 1;
    }

    let has_line_breaks = cell.value.contains('\n');
    if !cell.style.wrap_text && !has_line_breaks {
        return 1;
    }

    cell.value
        .split('\n')
        .map(|line| {
            if cell.style.wrap_text {
                wrapped_line_count(line, width)
            } else {
                1
            }
        })
        .sum::<usize>()
        .max(1)
}

fn wrapped_line_count(line: &str, width: f32) -> usize {
    let available_width = (width - AUTO_ROW_HORIZONTAL_PADDING).max(AUTO_ROW_CHAR_WIDTH);
    let mut line_count = 1;
    let mut current_width = 0.0;

    for _ in line.chars() {
        if current_width > 0.0 && current_width + AUTO_ROW_CHAR_WIDTH > available_width {
            line_count += 1;
            current_width = 0.0;
        }
        current_width += AUTO_ROW_CHAR_WIDTH;
    }

    line_count
}

pub(crate) const DEFAULT_COLUMN_WIDTH: f32 = 120.0;
pub(crate) const DEFAULT_ROW_HEIGHT: f32 = 24.0;
const AUTO_ROW_CHAR_WIDTH: f32 = 7.0;
const AUTO_ROW_HORIZONTAL_PADDING: f32 = 8.0;

#[derive(Debug, Clone, Default)]
pub(crate) struct CellData {
    pub(crate) value: String,
    pub(crate) formula: Option<String>,
    pub(crate) raw_value: CellRawValue,
    pub(crate) style: CellStyle,
    pub(crate) display_format: Option<CellDisplayFormat>,
    pub(crate) formula_value_was_uncached: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct FormulaAudit {
    pub(crate) sheet: String,
    pub(crate) uncached_values: usize,
    pub(crate) cached_matches: usize,
    pub(crate) inconsistencies: Vec<FormulaInconsistency>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct FormulaInconsistency {
    pub(crate) cell: String,
    pub(crate) formula: String,
    pub(crate) cached_value: String,
    pub(crate) calculated_value: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) enum CellRawValue {
    #[default]
    Empty,
    Number(f64),
    Bool(bool),
    DateTime,
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CellCoord {
    pub(crate) row: usize,
    pub(crate) col: usize,
}

impl CellCoord {
    pub(crate) const fn new(row: usize, col: usize) -> Self {
        Self { row, col }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SearchDirection {
    Forward,
    Backward,
}

/// Find the next cell whose `value` or `formula` (case-insensitive) contains
/// `query_lower`. Searches strictly *after* `start` (Forward) or *before* it
/// (Backward), wraps around once, and returns the first match. Returns `None`
/// for an empty query, empty sheet, or no match. `query_lower` is assumed to
/// already be lowercased by the caller so we only allocate once per search.
pub(crate) fn find_next_match(
    sheet: &SheetData,
    start: CellCoord,
    query_lower: &str,
    direction: SearchDirection,
) -> Option<CellCoord> {
    if query_lower.is_empty() {
        return None;
    }
    let rows = sheet.row_count();
    let cols = sheet.col_count();
    let total = rows.checked_mul(cols).filter(|t| *t > 0)?;
    let start_row = start.row.min(rows - 1);
    let start_col = start.col.min(cols - 1);
    let start_idx = start_row * cols + start_col;

    for step in 1..=total {
        let idx = match direction {
            SearchDirection::Forward => (start_idx + step) % total,
            SearchDirection::Backward => (start_idx + total - step) % total,
        };
        let row = idx / cols;
        let col = idx % cols;
        let cell = sheet.cell_data(row, col);
        if cell.value.to_lowercase().contains(query_lower)
            || cell
                .formula
                .as_deref()
                .is_some_and(|f| f.to_lowercase().contains(query_lower))
        {
            return Some(CellCoord::new(row, col));
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CellRange {
    pub(crate) start: CellCoord,
    pub(crate) end: CellCoord,
}

impl CellRange {
    pub(crate) const fn single(coord: CellCoord) -> Self {
        Self {
            start: coord,
            end: coord,
        }
    }

    pub(crate) const fn new(start: CellCoord, end: CellCoord) -> Self {
        Self { start, end }
    }

    pub(crate) fn normalized(self) -> Self {
        Self {
            start: CellCoord {
                row: self.start.row.min(self.end.row),
                col: self.start.col.min(self.end.col),
            },
            end: CellCoord {
                row: self.start.row.max(self.end.row),
                col: self.start.col.max(self.end.col),
            },
        }
    }

    pub(crate) fn contains(self, row: usize, col: usize) -> bool {
        let normalized = self.normalized();
        row >= normalized.start.row
            && row <= normalized.end.row
            && col >= normalized.start.col
            && col <= normalized.end.col
    }

    pub(crate) fn intersects_row(self, row: usize) -> bool {
        let normalized = self.normalized();
        row >= normalized.start.row && row <= normalized.end.row
    }

    pub(crate) fn intersects_col(self, col: usize) -> bool {
        let normalized = self.normalized();
        col >= normalized.start.col && col <= normalized.end.col
    }

    pub(crate) fn edge_sides(self, row: usize, col: usize) -> SelectionEdgeSides {
        let normalized = self.normalized();
        if !self.contains(row, col) {
            return SelectionEdgeSides::default();
        }

        let mut edges = SelectionEdgeSides::default();
        if row == normalized.start.row {
            edges.insert_top();
        }
        if col == normalized.end.col {
            edges.insert_right();
        }
        if row == normalized.end.row {
            edges.insert_bottom();
        }
        if col == normalized.start.col {
            edges.insert_left();
        }
        edges
    }

    pub(crate) fn cell_count(self) -> usize {
        let normalized = self.normalized();
        (normalized.end.row - normalized.start.row + 1)
            * (normalized.end.col - normalized.start.col + 1)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SelectionEdgeSides(u8);

impl SelectionEdgeSides {
    const TOP: u8 = 1;
    const RIGHT: u8 = 1 << 1;
    const BOTTOM: u8 = 1 << 2;
    const LEFT: u8 = 1 << 3;

    fn insert_top(&mut self) {
        self.0 |= Self::TOP;
    }

    fn insert_right(&mut self) {
        self.0 |= Self::RIGHT;
    }

    fn insert_bottom(&mut self) {
        self.0 |= Self::BOTTOM;
    }

    fn insert_left(&mut self) {
        self.0 |= Self::LEFT;
    }

    pub(crate) fn top(self) -> bool {
        self.0 & Self::TOP != 0
    }

    pub(crate) fn right(self) -> bool {
        self.0 & Self::RIGHT != 0
    }

    pub(crate) fn bottom(self) -> bool {
        self.0 & Self::BOTTOM != 0
    }

    pub(crate) fn left(self) -> bool {
        self.0 & Self::LEFT != 0
    }

    pub(crate) fn any(self) -> bool {
        self.0 != 0
    }

    pub(crate) fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct SelectionSummary {
    pub(crate) selected_cells: usize,
    pub(crate) numeric_cells: usize,
    pub(crate) sum: f64,
    pub(crate) min: Option<f64>,
    pub(crate) max: Option<f64>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct CellStyle {
    pub(crate) bold: bool,
    pub(crate) background_color: Option<u32>,
    pub(crate) text_color: Option<u32>,
    pub(crate) wrap_text: bool,
    pub(crate) borders: CellBorders,
}

/// Explicit cell borders defined by the workbook. Each side holds the border
/// color when present; `None` means the side has no author-defined border and
/// falls back to the viewer's default grid line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct CellBorders {
    pub(crate) top: Option<u32>,
    pub(crate) right: Option<u32>,
    pub(crate) bottom: Option<u32>,
    pub(crate) left: Option<u32>,
}

impl CellBorders {
    pub(crate) fn any(&self) -> bool {
        self.top.is_some() || self.right.is_some() || self.bottom.is_some() || self.left.is_some()
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct InspectedSheet {
    sheet: String,
    rows: usize,
    cols: usize,
    cells: Vec<InspectedCell>,
}

#[derive(Debug, Serialize)]
struct InspectedCell {
    x: String,
    y: usize,
    display_value: String,
    fg: String,
    bg: String,
    bold: bool,
    width: f32,
    height: f32,
}

pub(crate) fn load_workbook(path: &Path) -> Result<WorkbookData> {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("csv") => load_csv(path),
        Some("parquet") => load_parquet(path),
        Some("xlsx") => crate::sources::xlsx::load_xlsx(path),
        Some(extension) => {
            bail!("unsupported file extension '.{extension}'; expected .csv, .parquet, or .xlsx")
        }
        None => bail!("unsupported file without extension; expected .csv, .parquet, or .xlsx"),
    }
}

fn load_csv(path: &Path) -> Result<WorkbookData> {
    Ok(WorkbookData::new(
        path.to_owned(),
        vec![crate::sources::csv::load_csv_sheet(path)?],
    ))
}

fn load_parquet(path: &Path) -> Result<WorkbookData> {
    Ok(WorkbookData::new(
        path.to_owned(),
        vec![crate::sources::parquet::load_parquet_sheet(path)?],
    ))
}

pub(crate) fn calculate_missing_formula_values(sheets: &mut [SheetData]) {
    if !sheets.iter().any(SheetData::has_missing_formula_values) {
        return;
    }

    let Ok(mut workbook) = build_formula_workbook(sheets, FormulaWorkbookMode::MissingOnly) else {
        return;
    };
    if workbook.prepare_graph_all().is_err() {
        return;
    }

    for sheet in sheets {
        let sheet_name = sheet.name.clone();
        let Some(source) = sheet.eager_source_mut() else {
            continue;
        };

        for row_ix in 0..source.row_count {
            for col_ix in 0..source.col_count {
                let Some(cell) = source
                    .rows
                    .get_mut(row_ix)
                    .and_then(|columns| columns.get_mut(col_ix))
                else {
                    continue;
                };

                if cell.formula.as_deref().is_none_or(str::is_empty) || !cell.value.is_empty() {
                    continue;
                }

                let (Some(row), Some(col)) = (coord_u32(row_ix), coord_u32(col_ix)) else {
                    continue;
                };
                let Ok(value) = workbook.evaluate_cell(&sheet_name, row, col) else {
                    continue;
                };
                let Some((display_value, raw_value)) =
                    formula_value_to_cell_value(value, cell.display_format.as_ref())
                else {
                    continue;
                };

                cell.value = display_value;
                cell.raw_value = raw_value;
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum FormulaWorkbookMode {
    MissingOnly,
    AllFormulas,
}

fn build_formula_workbook(
    sheets: &[SheetData],
    mode: FormulaWorkbookMode,
) -> Result<FormulaWorkbook> {
    let mut workbook = FormulaWorkbook::new();

    for sheet in sheets {
        workbook.add_sheet(&sheet.name)?;
    }

    for sheet in sheets {
        for row_ix in 0..sheet.row_count() {
            for col_ix in 0..sheet.col_count() {
                let cell = sheet.cell_data(row_ix, col_ix);
                if let Some(formula) = cell
                    .formula
                    .as_deref()
                    .filter(|formula| !formula.is_empty())
                    .filter(|_| {
                        matches!(mode, FormulaWorkbookMode::AllFormulas) || cell.value.is_empty()
                    })
                {
                    let formula = formula_with_equals(formula);
                    workbook.set_formula(&sheet.name, coord(row_ix)?, coord(col_ix)?, &formula)?;
                } else if let Some(value) = cell_value_to_formula_value(&cell) {
                    workbook.set_value(&sheet.name, coord(row_ix)?, coord(col_ix)?, value)?;
                }
            }
        }
    }

    Ok(workbook)
}

fn coord(index: usize) -> Result<u32> {
    u32::try_from(index + 1).with_context(|| format!("cell coordinate {index} is too large"))
}

fn coord_u32(index: usize) -> Option<u32> {
    u32::try_from(index + 1).ok()
}

fn cell_value_to_formula_value(cell: &CellData) -> Option<LiteralValue> {
    match cell.raw_value {
        CellRawValue::Empty => {
            (!cell.value.is_empty()).then(|| LiteralValue::Text(cell.value.clone()))
        }
        CellRawValue::Number(value) => Some(LiteralValue::Number(value)),
        CellRawValue::Bool(value) => Some(LiteralValue::Boolean(value)),
        CellRawValue::Text | CellRawValue::DateTime => Some(LiteralValue::Text(cell.value.clone())),
    }
}

fn formula_value_to_cell_value(
    value: LiteralValue,
    format: Option<&CellDisplayFormat>,
) -> Option<(String, CellRawValue)> {
    match value {
        LiteralValue::Empty => Some((String::new(), CellRawValue::Empty)),
        LiteralValue::Int(value) => Some((
            format.map_or_else(
                || value.to_string(),
                |format| format.format_number(value as f64),
            ),
            CellRawValue::Number(value as f64),
        )),
        LiteralValue::Number(value) => Some((
            format.map_or_else(
                || display_float(value),
                |format| format.format_number(value),
            ),
            CellRawValue::Number(value),
        )),
        LiteralValue::Boolean(value) => Some((value.to_string(), CellRawValue::Bool(value))),
        LiteralValue::Text(value) => Some((value, CellRawValue::Text)),
        LiteralValue::Date(value) => Some((value.to_string(), CellRawValue::DateTime)),
        LiteralValue::DateTime(value) => Some((value.to_string(), CellRawValue::DateTime)),
        LiteralValue::Time(value) => Some((value.to_string(), CellRawValue::DateTime)),
        LiteralValue::Duration(value) => Some((value.to_string(), CellRawValue::DateTime)),
        _ => None,
    }
}

fn formula_with_equals(formula: &str) -> String {
    if formula.starts_with('=') {
        formula.to_owned()
    } else {
        format!("={formula}")
    }
}

pub(crate) fn display_float(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        value.to_string()
    }
}

/// A parsed Excel / Google Sheets number-format code.
///
/// The original `code` is retained so equality (relied upon by
/// `common_numeric_format_in_range`) is a cheap string comparison: parsing is
/// pure, so identical codes always parse to identical section trees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CellDisplayFormat {
    code: String,
    sections: Vec<Section>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Section {
    kind: SectionKind,
    number: Option<NumberFormat>,
    date: Vec<DateToken>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SectionKind {
    Number,
    Date,
    Text,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct NumberFormat {
    prefix: Vec<Atom>,
    suffix: Vec<Atom>,
    int_zeros: usize,
    grouping: bool,
    frac_zeros: usize,
    frac_hashes: usize,
    /// Number of `%` signs: scale by 100 for each.
    percent: u32,
    /// Trailing commas: divide by 1000 for each.
    scale_commas: u32,
    scientific: Option<SciFormat>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SciFormat {
    exp_zeros: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Atom {
    Lit(String),
    /// `_x` width spacer or `*x` fill — rendered as a single space.
    Space,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DateToken {
    Field(DateField),
    Lit(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DateField {
    Year2,
    Year4,
    MonthNum,
    MonthNum2,
    MonthAbbr,
    MonthFull,
    MonthLetter,
    Day,
    Day2,
    WeekdayAbbr,
    WeekdayFull,
    Hour,
    Hour2,
    Minute,
    Minute2,
    Second,
    Second2,
    SubSecond(usize),
    AmPm,
    ElapsedHours,
    ElapsedMinutes,
    ElapsedSeconds,
}

impl CellDisplayFormat {
    pub(crate) fn from_format_code(format_code: &str) -> Option<Self> {
        let trimmed = format_code.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("general") {
            return None;
        }

        let sections: Vec<Section> = split_sections(format_code)
            .iter()
            .map(|section| parse_section(section))
            .collect();

        if sections.is_empty() || !sections_are_meaningful(&sections) {
            return None;
        }

        Some(Self {
            code: format_code.to_owned(),
            sections,
        })
    }

    pub(crate) fn format_number(&self, value: f64) -> String {
        let numeric: Vec<&Section> = self
            .sections
            .iter()
            .filter(|section| section.kind != SectionKind::Text)
            .collect();
        if numeric.is_empty() {
            return display_float(value);
        }

        let (section, prepend_minus) = select_number_section(&numeric, value);
        let Some(number) = &section.number else {
            return display_float(value);
        };

        let body = render_number(number, value.abs());
        if prepend_minus {
            format!("-{body}")
        } else {
            body
        }
    }

    pub(crate) fn format_datetime(
        &self,
        serial: f64,
        ymd_hms_milli: (u16, u8, u8, u8, u8, u8, u16),
    ) -> String {
        match self
            .sections
            .iter()
            .find(|section| section.kind == SectionKind::Date)
        {
            Some(section) => render_date(&section.date, serial, ymd_hms_milli),
            None => default_datetime_string(ymd_hms_milli),
        }
    }

    /// True when the first section is a date/time pattern, so callers know to
    /// route an Excel serial datetime through [`Self::format_datetime`].
    pub(crate) fn is_datetime(&self) -> bool {
        self.sections
            .first()
            .is_some_and(|section| section.kind == SectionKind::Date)
    }
}

/// Split a format code into its `;`-separated sections, ignoring separators that
/// live inside quotes, escapes, or `[...]` brackets. Excel uses at most 4.
fn split_sections(code: &str) -> Vec<String> {
    let mut sections = Vec::new();
    let mut current = String::new();
    let mut chars = code.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                current.push(c);
                for d in chars.by_ref() {
                    current.push(d);
                    if d == '"' {
                        break;
                    }
                }
            }
            '\\' => {
                current.push(c);
                if let Some(d) = chars.next() {
                    current.push(d);
                }
            }
            '[' => {
                current.push(c);
                for d in chars.by_ref() {
                    current.push(d);
                    if d == ']' {
                        break;
                    }
                }
            }
            ';' => {
                sections.push(std::mem::take(&mut current));
                if sections.len() == 4 {
                    return sections;
                }
            }
            _ => current.push(c),
        }
    }
    sections.push(current);
    sections
}

fn parse_section(section: &str) -> Section {
    match classify_section(section) {
        SectionKind::Date => Section {
            kind: SectionKind::Date,
            number: None,
            date: parse_date_section(section),
        },
        SectionKind::Text => Section {
            kind: SectionKind::Text,
            number: None,
            date: Vec::new(),
        },
        SectionKind::Number => Section {
            kind: SectionKind::Number,
            number: Some(parse_number_section(section)),
            date: Vec::new(),
        },
    }
}

fn classify_section(section: &str) -> SectionKind {
    let mut has_at = false;
    let mut has_number = false;
    let mut has_date = false;
    let mut chars = section.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                for d in chars.by_ref() {
                    if d == '"' {
                        break;
                    }
                }
            }
            '\\' | '_' | '*' => {
                chars.next();
            }
            '[' => {
                let mut content = String::new();
                for d in chars.by_ref() {
                    if d == ']' {
                        break;
                    }
                    content.push(d);
                }
                if matches!(
                    content.to_ascii_lowercase().as_str(),
                    "h" | "hh" | "m" | "mm" | "s" | "ss"
                ) {
                    has_date = true;
                }
            }
            '@' => has_at = true,
            '0' | '#' | '?' | 'E' | 'e' => has_number = true,
            'y' | 'Y' | 'd' | 'D' | 'h' | 'H' | 's' | 'S' | 'm' | 'M' => has_date = true,
            _ => {}
        }
    }

    if has_date {
        SectionKind::Date
    } else if has_at && !has_number {
        SectionKind::Text
    } else {
        SectionKind::Number
    }
}

/// Count a run of `target` (case-insensitive) starting at `start`.
fn run_len(chars: &[char], start: usize, target: char) -> usize {
    chars[start..]
        .iter()
        .take_while(|c| c.eq_ignore_ascii_case(&target))
        .count()
}

/// Intermediate date token; month/minute ambiguity is resolved afterwards.
enum RawDate {
    Field(DateField),
    Month(usize),
    Lit(String),
}

fn parse_date_section(section: &str) -> Vec<DateToken> {
    let chars: Vec<char> = section.chars().collect();
    let mut raw: Vec<RawDate> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '"' => {
                i += 1;
                let mut lit = String::new();
                while i < chars.len() && chars[i] != '"' {
                    lit.push(chars[i]);
                    i += 1;
                }
                i += 1;
                raw.push(RawDate::Lit(lit));
            }
            '\\' => {
                i += 1;
                if i < chars.len() {
                    raw.push(RawDate::Lit(chars[i].to_string()));
                    i += 1;
                }
            }
            '_' | '*' => {
                i += 2;
                raw.push(RawDate::Lit(" ".to_owned()));
            }
            '[' => {
                i += 1;
                let mut content = String::new();
                while i < chars.len() && chars[i] != ']' {
                    content.push(chars[i]);
                    i += 1;
                }
                i += 1;
                match content.to_ascii_lowercase().as_str() {
                    "h" | "hh" => raw.push(RawDate::Field(DateField::ElapsedHours)),
                    "m" | "mm" => raw.push(RawDate::Field(DateField::ElapsedMinutes)),
                    "s" | "ss" => raw.push(RawDate::Field(DateField::ElapsedSeconds)),
                    _ => {}
                }
            }
            'y' | 'Y' => {
                let n = run_len(&chars, i, 'y');
                i += n;
                raw.push(RawDate::Field(if n <= 2 {
                    DateField::Year2
                } else {
                    DateField::Year4
                }));
            }
            'm' | 'M' => {
                let n = run_len(&chars, i, 'm');
                i += n;
                raw.push(RawDate::Month(n));
            }
            'd' | 'D' => {
                let n = run_len(&chars, i, 'd');
                i += n;
                raw.push(RawDate::Field(match n {
                    1 => DateField::Day,
                    2 => DateField::Day2,
                    3 => DateField::WeekdayAbbr,
                    _ => DateField::WeekdayFull,
                }));
            }
            'h' | 'H' => {
                let n = run_len(&chars, i, 'h');
                i += n;
                raw.push(RawDate::Field(if n >= 2 {
                    DateField::Hour2
                } else {
                    DateField::Hour
                }));
            }
            's' | 'S' => {
                let n = run_len(&chars, i, 's');
                i += n;
                raw.push(RawDate::Field(if n >= 2 {
                    DateField::Second2
                } else {
                    DateField::Second
                }));
            }
            'a' | 'A' => {
                if let Some(len) = ampm_match(&chars, i) {
                    i += len;
                    raw.push(RawDate::Field(DateField::AmPm));
                } else {
                    raw.push(RawDate::Lit(c.to_string()));
                    i += 1;
                }
            }
            '.' => {
                if i + 1 < chars.len() && chars[i + 1] == '0' {
                    let n = run_len(&chars, i + 1, '0');
                    i += 1 + n;
                    raw.push(RawDate::Field(DateField::SubSecond(n)));
                } else {
                    raw.push(RawDate::Lit(".".to_owned()));
                    i += 1;
                }
            }
            _ => {
                raw.push(RawDate::Lit(c.to_string()));
                i += 1;
            }
        }
    }
    resolve_month_minute(&raw)
}

/// Excel's `am/pm` and `a/p` 12-hour markers.
fn ampm_match(chars: &[char], i: usize) -> Option<usize> {
    let rest: String = chars[i..].iter().collect::<String>().to_ascii_lowercase();
    if rest.starts_with("am/pm") {
        Some(5)
    } else if rest.starts_with("a/p") {
        Some(3)
    } else {
        None
    }
}

/// A run of `m` is minute (not month) when its nearest non-literal neighbour is
/// an hour before it or a second after it.
fn resolve_month_minute(raw: &[RawDate]) -> Vec<DateToken> {
    raw.iter()
        .enumerate()
        .map(|(idx, token)| match token {
            RawDate::Lit(s) => DateToken::Lit(s.clone()),
            RawDate::Field(field) => DateToken::Field(*field),
            RawDate::Month(len) => {
                let field = if month_is_minute(raw, idx) {
                    if *len >= 2 {
                        DateField::Minute2
                    } else {
                        DateField::Minute
                    }
                } else {
                    match len {
                        1 => DateField::MonthNum,
                        2 => DateField::MonthNum2,
                        3 => DateField::MonthAbbr,
                        4 => DateField::MonthFull,
                        _ => DateField::MonthLetter,
                    }
                };
                DateToken::Field(field)
            }
        })
        .collect()
}

fn month_is_minute(raw: &[RawDate], idx: usize) -> bool {
    let prev = raw[..idx].iter().rev().find_map(|token| match token {
        RawDate::Field(DateField::Hour | DateField::Hour2 | DateField::ElapsedHours) => Some(true),
        RawDate::Field(_) | RawDate::Month(_) => Some(false),
        RawDate::Lit(_) => None,
    });
    if prev == Some(true) {
        return true;
    }
    let next = raw[idx + 1..].iter().find_map(|token| match token {
        RawDate::Field(DateField::Second | DateField::Second2 | DateField::ElapsedSeconds) => {
            Some(true)
        }
        RawDate::Field(_) | RawDate::Month(_) => Some(false),
        RawDate::Lit(_) => None,
    });
    next == Some(true)
}

/// Locate the first contiguous run of numeric placeholders (`0 # ? , .`) that
/// contains at least one digit placeholder. Returns the half-open span; an empty
/// span (`start == end`) means the section has no number to render.
fn find_core_span(chars: &[char]) -> (usize, usize) {
    // Find the first digit placeholder, skipping quoted/bracketed/escaped regions
    // (a `[$£-809]` currency bracket contains literal digits that are not part of
    // the number pattern).
    let mut i = 0;
    let mut first_digit = None;
    while i < chars.len() {
        match chars[i] {
            '"' => {
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    i += 1;
                }
                i += 1;
            }
            '[' => {
                i += 1;
                while i < chars.len() && chars[i] != ']' {
                    i += 1;
                }
                i += 1;
            }
            '\\' => i += 2,
            '0' | '#' | '?' => {
                first_digit = Some(i);
                break;
            }
            _ => i += 1,
        }
    }
    let Some(first_digit) = first_digit else {
        return (chars.len(), chars.len());
    };
    let mut start = first_digit;
    while start > 0 && matches!(chars[start - 1], ',' | '.') {
        start -= 1;
    }
    let mut end = first_digit;
    while end < chars.len() && matches!(chars[end], '0' | '#' | '?' | ',' | '.') {
        end += 1;
    }
    (start, end)
}

fn parse_number_section(section: &str) -> NumberFormat {
    let chars: Vec<char> = section.chars().collect();
    let (core_start, core_end) = find_core_span(&chars);

    let mut number = NumberFormat {
        prefix: parse_literals(&chars[..core_start]),
        ..NumberFormat::default()
    };
    parse_core(&chars[core_start..core_end], &mut number);
    parse_suffix(&chars[core_end..], &mut number);

    // Count `%` anywhere outside quotes/brackets (it is also emitted as a literal).
    number.percent = count_percent(&chars);
    number
}

fn count_percent(chars: &[char]) -> u32 {
    let mut count = 0;
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '"' => {
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    i += 1;
                }
                i += 1;
            }
            '[' => {
                i += 1;
                while i < chars.len() && chars[i] != ']' {
                    i += 1;
                }
                i += 1;
            }
            '\\' | '_' | '*' => i += 2,
            '%' => {
                count += 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    count
}

fn parse_core(core: &[char], number: &mut NumberFormat) {
    let last_digit = core.iter().rposition(|c| matches!(c, '0' | '#' | '?'));
    let mut in_fraction = false;
    for (idx, &c) in core.iter().enumerate() {
        match c {
            '0' => {
                if in_fraction {
                    number.frac_zeros += 1;
                } else {
                    number.int_zeros += 1;
                }
            }
            '#' | '?' if in_fraction => number.frac_hashes += 1,
            '#' | '?' => {}
            '.' => in_fraction = true,
            ',' => match last_digit {
                Some(last) if idx < last => number.grouping = true,
                _ => number.scale_commas += 1,
            },
            _ => {}
        }
    }
}

fn parse_literals(chars: &[char]) -> Vec<Atom> {
    let mut atoms = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '"' => {
                i += 1;
                let mut lit = String::new();
                while i < chars.len() && chars[i] != '"' {
                    lit.push(chars[i]);
                    i += 1;
                }
                i += 1;
                if !lit.is_empty() {
                    atoms.push(Atom::Lit(lit));
                }
            }
            '\\' => {
                i += 1;
                if i < chars.len() {
                    atoms.push(Atom::Lit(chars[i].to_string()));
                    i += 1;
                }
            }
            '_' | '*' => {
                i += 2;
                atoms.push(Atom::Space);
            }
            '[' => {
                i += 1;
                let mut content = String::new();
                while i < chars.len() && chars[i] != ']' {
                    content.push(chars[i]);
                    i += 1;
                }
                i += 1;
                if let Some(symbol) = currency_symbol(&content).filter(|s| !s.is_empty()) {
                    atoms.push(Atom::Lit(symbol));
                }
            }
            _ => {
                atoms.push(Atom::Lit(c.to_string()));
                i += 1;
            }
        }
    }
    atoms
}

fn parse_suffix(chars: &[char], number: &mut NumberFormat) {
    let mut atoms = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            'E' | 'e' if i + 1 < chars.len() && matches!(chars[i + 1], '+' | '-') => {
                i += 2;
                let mut exp_zeros = 0;
                while i < chars.len() && matches!(chars[i], '0' | '#' | '?') {
                    exp_zeros += 1;
                    i += 1;
                }
                number.scientific = Some(SciFormat {
                    exp_zeros: exp_zeros.max(1),
                });
            }
            '"' => {
                i += 1;
                let mut lit = String::new();
                while i < chars.len() && chars[i] != '"' {
                    lit.push(chars[i]);
                    i += 1;
                }
                i += 1;
                if !lit.is_empty() {
                    atoms.push(Atom::Lit(lit));
                }
            }
            '\\' => {
                i += 1;
                if i < chars.len() {
                    atoms.push(Atom::Lit(chars[i].to_string()));
                    i += 1;
                }
            }
            '_' | '*' => {
                i += 2;
                atoms.push(Atom::Space);
            }
            '[' => {
                i += 1;
                let mut content = String::new();
                while i < chars.len() && chars[i] != ']' {
                    content.push(chars[i]);
                    i += 1;
                }
                i += 1;
                if let Some(symbol) = currency_symbol(&content).filter(|s| !s.is_empty()) {
                    atoms.push(Atom::Lit(symbol));
                }
            }
            _ => {
                atoms.push(Atom::Lit(c.to_string()));
                i += 1;
            }
        }
    }
    number.suffix = atoms;
}

/// Extract the literal currency symbol from a `[$symbol-lcid]` bracket. The LCID
/// is ignored (no locale-specific grouping/calendar). Returns `None` for
/// non-currency brackets like `[Red]` or `[>=100]`.
fn currency_symbol(content: &str) -> Option<String> {
    let rest = content.strip_prefix('$')?;
    let symbol = match rest.rfind('-') {
        Some(idx) => &rest[..idx],
        None => rest,
    };
    Some(symbol.to_owned())
}

fn sections_are_meaningful(sections: &[Section]) -> bool {
    if sections.len() > 1 {
        return true;
    }
    match sections[0].kind {
        SectionKind::Date => true,
        SectionKind::Text => false,
        SectionKind::Number => sections[0].number.as_ref().is_some_and(|number| {
            number.grouping
                || number.frac_zeros > 0
                || number.frac_hashes > 0
                || number.percent > 0
                || number.scale_commas > 0
                || number.scientific.is_some()
                || !number.prefix.is_empty()
                || !number.suffix.is_empty()
        }),
    }
}

/// Choose the section for `value` by sign. Returns the section plus whether the
/// caller must prepend a `-` (only when a single section renders a negative).
fn select_number_section<'a>(sections: &[&'a Section], value: f64) -> (&'a Section, bool) {
    let has_negative = sections.len() >= 2;
    let has_zero = sections.len() >= 3;
    if value < 0.0 && has_negative {
        (sections[1], false)
    } else if value == 0.0 && has_zero {
        (sections[2], false)
    } else if value < 0.0 {
        (sections[0], true)
    } else {
        (sections[0], false)
    }
}

fn render_number(number: &NumberFormat, value: f64) -> String {
    let mut scaled = value;
    for _ in 0..number.percent {
        scaled *= 100.0;
    }
    for _ in 0..number.scale_commas {
        scaled /= 1000.0;
    }

    let body = match &number.scientific {
        Some(sci) => render_scientific(number, scaled, sci),
        None => render_plain_number(number, scaled),
    };

    let mut out = String::new();
    render_atoms(&number.prefix, &mut out);
    out.push_str(&body);
    render_atoms(&number.suffix, &mut out);
    out
}

fn render_plain_number(number: &NumberFormat, value: f64) -> String {
    let decimals = number.frac_zeros + number.frac_hashes;
    let rounded = round_half_away(value, decimals);
    let formatted = format!("{rounded:.decimals$}");
    let (int_part, frac_part) = match formatted.split_once('.') {
        Some((int, frac)) => (int.to_owned(), frac.to_owned()),
        None => (formatted, String::new()),
    };

    let mut int_str = int_part;
    while int_str.len() < number.int_zeros {
        int_str.insert(0, '0');
    }
    if number.int_zeros == 0 && int_str == "0" {
        int_str.clear();
    }
    if number.grouping {
        int_str = add_grouping(&int_str);
    }

    let frac_str = trim_fraction(&frac_part, number.frac_zeros);
    if frac_str.is_empty() {
        int_str
    } else {
        format!("{int_str}.{frac_str}")
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
fn render_scientific(number: &NumberFormat, value: f64, sci: &SciFormat) -> String {
    let decimals = number.frac_zeros + number.frac_hashes;
    let (mantissa, exp) = if value == 0.0 {
        (0.0, 0)
    } else {
        let mut exp = value.abs().log10().floor() as i32;
        let mut mantissa = value / 10f64.powi(exp);
        if round_half_away(mantissa.abs(), decimals) >= 10.0 {
            exp += 1;
            mantissa = value / 10f64.powi(exp);
        }
        (round_half_away(mantissa, decimals), exp)
    };
    let sign = if exp < 0 { '-' } else { '+' };
    format!(
        "{mantissa:.decimals$}E{sign}{:0width$}",
        exp.abs(),
        width = sci.exp_zeros
    )
}

fn render_atoms(atoms: &[Atom], out: &mut String) {
    for atom in atoms {
        match atom {
            Atom::Lit(s) => out.push_str(s),
            Atom::Space => out.push(' '),
        }
    }
}

fn trim_fraction(frac: &str, keep: usize) -> String {
    let bytes = frac.as_bytes();
    let mut end = bytes.len();
    while end > keep && bytes[end - 1] == b'0' {
        end -= 1;
    }
    frac[..end].to_owned()
}

#[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
fn round_half_away(value: f64, decimals: usize) -> f64 {
    let factor = 10f64.powi(decimals as i32);
    let scaled = value * factor;
    let rounded = if scaled >= 0.0 {
        (scaled + 0.5).floor()
    } else {
        (scaled - 0.5).ceil()
    };
    rounded / factor
}

const MONTH_ABBR: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const MONTH_FULL: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const WEEKDAY_ABBR: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const WEEKDAY_FULL: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// Day of week (0 = Sunday) via Sakamoto's algorithm. Computed from the calendar
/// date to avoid Excel's 1900 leap-year serial bug.
#[allow(clippy::cast_sign_loss)]
fn weekday_index(year: u16, month: u8, day: u8) -> usize {
    let table = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let mut y = i32::from(year);
    if month < 3 {
        y -= 1;
    }
    let w = (y + y / 4 - y / 100 + y / 400 + table[usize::from(month - 1)] + i32::from(day)) % 7;
    (((w % 7) + 7) % 7) as usize
}

fn render_date(
    tokens: &[DateToken],
    serial: f64,
    ymd_hms_milli: (u16, u8, u8, u8, u8, u8, u16),
) -> String {
    let has_ampm = tokens
        .iter()
        .any(|token| matches!(token, DateToken::Field(DateField::AmPm)));

    let mut out = String::new();
    for token in tokens {
        match token {
            DateToken::Lit(s) => out.push_str(s),
            DateToken::Field(field) => {
                out.push_str(&render_date_field(*field, serial, ymd_hms_milli, has_ampm));
            }
        }
    }
    out
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn render_date_field(
    field: DateField,
    serial: f64,
    ymd_hms_milli: (u16, u8, u8, u8, u8, u8, u16),
    has_ampm: bool,
) -> String {
    let (year, month, day, hour, minute, second, milli) = ymd_hms_milli;
    let month_ix = usize::from(month.saturating_sub(1)).min(11);
    let hour12 = match hour % 12 {
        0 => 12,
        h => h,
    };
    let display_hour = if has_ampm { hour12 } else { hour };

    match field {
        DateField::Year2 => format!("{:02}", year % 100),
        DateField::Year4 => format!("{year:04}"),
        DateField::MonthNum => month.to_string(),
        DateField::MonthNum2 => format!("{month:02}"),
        DateField::MonthAbbr => MONTH_ABBR[month_ix].to_owned(),
        DateField::MonthFull => MONTH_FULL[month_ix].to_owned(),
        DateField::MonthLetter => MONTH_FULL[month_ix][..1].to_owned(),
        DateField::Day => day.to_string(),
        DateField::Day2 => format!("{day:02}"),
        DateField::WeekdayAbbr => WEEKDAY_ABBR[weekday_index(year, month, day)].to_owned(),
        DateField::WeekdayFull => WEEKDAY_FULL[weekday_index(year, month, day)].to_owned(),
        DateField::Hour => display_hour.to_string(),
        DateField::Hour2 => format!("{display_hour:02}"),
        DateField::Minute => minute.to_string(),
        DateField::Minute2 => format!("{minute:02}"),
        DateField::Second => second.to_string(),
        DateField::Second2 => format!("{second:02}"),
        DateField::SubSecond(n) => format!("{milli:03}")[..n.min(3)].to_owned(),
        DateField::AmPm => (if hour < 12 { "AM" } else { "PM" }).to_owned(),
        DateField::ElapsedHours => ((serial * 24.0).floor() as i64).to_string(),
        DateField::ElapsedMinutes => ((serial * 24.0 * 60.0).floor() as i64).to_string(),
        DateField::ElapsedSeconds => ((serial * 24.0 * 60.0 * 60.0).floor() as i64).to_string(),
    }
}

fn default_datetime_string(ymd_hms_milli: (u16, u8, u8, u8, u8, u8, u16)) -> String {
    let (year, month, day, hour, minute, second, _) = ymd_hms_milli;
    if hour == 0 && minute == 0 && second == 0 {
        format!("{year:04}-{month:02}-{day:02}")
    } else {
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}")
    }
}

fn add_grouping(value: &str) -> String {
    let mut grouped = String::new();
    for (ix, ch) in value.chars().rev().enumerate() {
        if ix > 0 && ix.is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    grouped.chars().rev().collect()
}

fn color_hex(color: u32) -> String {
    format!("{color:06x}")
}

fn css_color(color: u32) -> String {
    format!("{color:06x}")
}

fn round2(value: f32) -> f32 {
    (value * 100.0).round() / 100.0
}

pub(crate) fn column_label(index: usize) -> String {
    column_name(index)
}

fn cell_label(row: usize, col: usize) -> String {
    format!("{}{}", column_name(col), row + 1)
}

fn column_name(mut index: usize) -> String {
    let mut name = String::new();

    loop {
        let remainder = index % 26;
        name.insert(
            0,
            char::from(b'A' + u8::try_from(remainder).expect("column remainder")),
        );

        if index < 26 {
            break;
        }

        index = (index / 26) - 1;
    }

    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sheet_merges_resolve_anchors_and_covered_cells() {
        let merges = SheetMerges::from_ranges([
            CellRange::new(CellCoord::new(0, 0), CellCoord::new(0, 2)),
            CellRange::new(CellCoord::new(2, 1), CellCoord::new(4, 1)),
            // Degenerate 1x1 ranges are dropped.
            CellRange::single(CellCoord::new(9, 9)),
        ]);

        assert_eq!(merges.regions().len(), 2);
        assert!(merges.anchor_at(0, 0).is_some());
        assert!(merges.anchor_at(0, 1).is_none());
        assert_eq!(merges.covered_anchor(0, 2), Some(CellCoord::new(0, 0)));
        assert_eq!(merges.covered_anchor(0, 0), None);
        assert_eq!(merges.covered_anchor(3, 1), Some(CellCoord::new(2, 1)));
        assert!(merges.region_at(4, 1).is_some());
        assert!(merges.region_at(5, 5).is_none());
        assert!(merges.anchor_at(9, 9).is_none());
    }

    use arrow_array::{BooleanArray, Int64Array, RecordBatch, StringArray};
    use arrow_schema::{DataType, Field, Schema};
    use calamine::Data;
    use parquet::{arrow::ArrowWriter, file::properties::WriterProperties};
    use std::{
        env,
        fs::{self, File},
        io::Write as _,
        sync::Arc,
        time::SystemTime,
    };
    use zip::{ZipWriter, write::SimpleFileOptions};

    use crate::sources::xlsx::{
        XlsxMetadata, display_cell, excel_column_width_to_px, load_xlsx, points_to_px,
    };

    #[test]
    fn rejects_unsupported_extension() {
        let error = load_workbook(Path::new("book.tsv")).unwrap_err();
        assert!(error.to_string().contains("unsupported file extension"));
    }

    #[test]
    fn loads_csv_with_quoted_and_uneven_rows() {
        let path = temp_file("spread-test.csv");
        fs::write(&path, "name,note\nAda,\"hello, csv\"\nGrace\n").unwrap();

        let workbook = load_csv(&path).unwrap();

        assert_eq!(workbook.row_count(), 3);
        assert_eq!(workbook.col_count(), 2);
        assert_eq!(workbook.cell(1, 0), "Ada");
        assert_eq!(workbook.cell(1, 1), "hello, csv");
        assert_eq!(workbook.cell(2, 0), "Grace");
        assert_eq!(workbook.cell(2, 1), "");

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn csv_uses_uniform_row_layout() {
        let path = temp_file("spread-layout.csv");
        fs::write(&path, "name,note\nAda,\"line 1\nline 2\"\n").unwrap();

        let workbook = load_csv(&path).unwrap();

        assert!(!workbook.sheet(0).is_fully_loaded());
        assert_eq!(workbook.cell(1, 1), "line 1\nline 2");
        assert!(matches!(
            workbook.sheet(0).row_layout(),
            SheetRowLayout::Uniform { row_count: 2, height }
                if (height - DEFAULT_ROW_HEIGHT).abs() < f32::EPSILON
        ));

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn loads_parquet_lazily_with_schema_header() {
        let path = temp_file("spread-test.parquet");
        write_parquet_file(&path);

        let workbook = load_workbook(&path).unwrap();

        assert!(!workbook.sheet(0).is_fully_loaded());
        assert_eq!(
            workbook.sheet_name(0),
            path.file_stem().unwrap().to_str().unwrap()
        );
        assert_eq!(workbook.row_count(), 4);
        assert_eq!(workbook.col_count(), 3);
        assert_eq!(workbook.cell(0, 0), "name");
        assert_eq!(workbook.cell(0, 1), "score");
        assert_eq!(workbook.cell(1, 0), "Ada");
        assert_eq!(workbook.cell(3, 0), "Linus");
        assert_eq!(workbook.cell(3, 1), "30");
        assert_eq!(
            workbook.sheet(0).freeze(),
            SheetFreeze {
                rows: 1,
                columns: 0,
            }
        );
        assert_eq!(
            workbook.cell_data(3, 1).raw_value,
            CellRawValue::Number(30.0)
        );
        assert_eq!(
            workbook.cell_data(2, 2).raw_value,
            CellRawValue::Bool(false)
        );
        assert!(matches!(
            workbook.sheet(0).row_layout(),
            SheetRowLayout::Uniform { row_count: 4, height }
                if (height - DEFAULT_ROW_HEIGHT).abs() < f32::EPSILON
        ));

        let summary = workbook
            .sheet(0)
            .summary_for_range(CellRange::new(CellCoord::new(1, 1), CellCoord::new(3, 1)));
        assert_eq!(summary.numeric_cells, 3);
        assert!((summary.sum - 60.0).abs() < f64::EPSILON);

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn multiline_cells_expand_auto_row_height_without_overriding_explicit_height() {
        let sheet = SheetData::new(
            Some("Sheet1".to_owned()),
            vec![vec![CellData {
                value: "line 1\nline 2\nline 3".to_owned(),
                ..Default::default()
            }]],
            Vec::new(),
            Vec::new(),
            DEFAULT_COLUMN_WIDTH,
            DEFAULT_ROW_HEIGHT,
        );

        assert!(sheet.row_height(0) > DEFAULT_ROW_HEIGHT);
        assert!(matches!(
            sheet.row_layout(),
            SheetRowLayout::Explicit { heights } if heights[0] > DEFAULT_ROW_HEIGHT
        ));

        let sheet = SheetData::new(
            Some("Sheet1".to_owned()),
            vec![vec![CellData {
                value: "line 1\nline 2\nline 3".to_owned(),
                ..Default::default()
            }]],
            Vec::new(),
            vec![30.0],
            DEFAULT_COLUMN_WIDTH,
            DEFAULT_ROW_HEIGHT,
        );

        assert!((sheet.row_height(0) - 30.0).abs() < 0.01);
    }

    #[test]
    fn loads_empty_csv_as_empty_grid() {
        let path = temp_file("spread-empty.csv");
        fs::write(&path, "").unwrap();

        let workbook = load_csv(&path).unwrap();

        assert_eq!(workbook.row_count(), 0);
        assert_eq!(workbook.col_count(), 0);

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn loads_cloud_usage_xlsx_fixture() {
        let path = Path::new("cloud-usage.xlsx");
        if !path.exists() {
            return;
        }

        let workbook = load_xlsx(path).unwrap();

        assert!(workbook.row_count() > 0);
        assert!(workbook.col_count() > 0);
        assert_eq!(workbook.cell(0, 4), "2026-02-09");
        assert!((0..workbook.row_count()).any(|row_ix| {
            (0..workbook.col_count()).any(|col_ix| !workbook.cell(row_ix, col_ix).is_empty())
        }));
    }

    #[test]
    fn loads_pydantic_by_numbers_dollar_formats() {
        let path = Path::new("pydantic-by-numbers.xlsx");
        if !path.exists() {
            return;
        }

        let workbook = load_xlsx(path).unwrap();

        // Column A is formatted `mmm yyyy`, matching Google Sheets' display.
        assert_eq!(workbook.cell(1, 0), "Jan 2025");
        assert_eq!(workbook.cell(1, 2), "$2,213");
        assert_eq!(workbook.cell(1, 5), "$26,556");
        assert_eq!(workbook.cell(2, 7), "113.74%");
        assert!(workbook.cell_data(0, 0).style.bold);
        assert!((workbook.column_width(0) - excel_column_width_to_px(18.38)).abs() < 0.01);
        assert!((workbook.column_width(6) - excel_column_width_to_px(12.63)).abs() < 0.01);
        assert!((workbook.row_height(0) - points_to_px(15.75)).abs() < 0.01);
        let traction = workbook.sheet(workbook.sheet_index("Open source traction").unwrap());
        assert!(traction.row_height(24) > DEFAULT_ROW_HEIGHT * 4.0);
        assert!(workbook.sheet_height() > 0.0);
    }

    #[test]
    fn calculates_missing_formula_cache_values() {
        let mut sheets = vec![
            SheetData::new(
                Some("Inputs".to_owned()),
                vec![vec![
                    CellData {
                        value: "2".to_owned(),
                        raw_value: CellRawValue::Number(2.0),
                        ..Default::default()
                    },
                    CellData {
                        value: "3".to_owned(),
                        raw_value: CellRawValue::Number(3.0),
                        ..Default::default()
                    },
                ]],
                Vec::new(),
                Vec::new(),
                DEFAULT_COLUMN_WIDTH,
                DEFAULT_ROW_HEIGHT,
            ),
            SheetData::new(
                Some("Summary".to_owned()),
                vec![vec![
                    CellData {
                        formula: Some("'Inputs'!A1+'Inputs'!B1".to_owned()),
                        ..Default::default()
                    },
                    CellData {
                        formula: Some("A1*4".to_owned()),
                        display_format: CellDisplayFormat::from_format_code("$#,##0"),
                        ..Default::default()
                    },
                ]],
                Vec::new(),
                Vec::new(),
                DEFAULT_COLUMN_WIDTH,
                DEFAULT_ROW_HEIGHT,
            ),
        ];

        calculate_missing_formula_values(&mut sheets);

        assert_eq!(sheets[1].cell(0, 0), "5");
        assert_eq!(sheets[1].cell(0, 1), "$20");
        assert_eq!(
            sheets[1].cell_data(0, 1).raw_value,
            CellRawValue::Number(20.0)
        );
    }

    #[test]
    fn calculates_business_plan_formula_cache_values() {
        let path = Path::new("business_plan.xlsx");
        if !path.exists() {
            return;
        }

        let workbook = load_xlsx(path).unwrap();
        let overview = workbook.sheet(0);

        assert_eq!(overview.cell(3, 1), "18");
        assert_eq!(overview.cell(4, 1), "$1,080,000");
        assert_eq!(overview.cell(10, 1), "$1,561,000");
    }

    #[test]
    fn audits_formula_cache_inconsistencies() {
        let workbook = WorkbookData::new(
            PathBuf::from("book.xlsx"),
            vec![
                SheetData::new(
                    Some("Inputs".to_owned()),
                    vec![vec![
                        CellData {
                            value: "2".to_owned(),
                            raw_value: CellRawValue::Number(2.0),
                            ..Default::default()
                        },
                        CellData {
                            value: "3".to_owned(),
                            raw_value: CellRawValue::Number(3.0),
                            ..Default::default()
                        },
                    ]],
                    Vec::new(),
                    Vec::new(),
                    DEFAULT_COLUMN_WIDTH,
                    DEFAULT_ROW_HEIGHT,
                ),
                SheetData::new(
                    Some("Summary".to_owned()),
                    vec![vec![
                        CellData {
                            value: "5".to_owned(),
                            formula: Some("'Inputs'!A1+'Inputs'!B1".to_owned()),
                            raw_value: CellRawValue::Number(5.0),
                            ..Default::default()
                        },
                        CellData {
                            value: "999".to_owned(),
                            formula: Some("A1*4".to_owned()),
                            raw_value: CellRawValue::Number(999.0),
                            ..Default::default()
                        },
                        CellData {
                            value: "5".to_owned(),
                            formula: Some("'Inputs'!A1+'Inputs'!B1".to_owned()),
                            raw_value: CellRawValue::Number(5.0),
                            formula_value_was_uncached: true,
                            ..Default::default()
                        },
                    ]],
                    Vec::new(),
                    Vec::new(),
                    DEFAULT_COLUMN_WIDTH,
                    DEFAULT_ROW_HEIGHT,
                ),
            ],
        );

        let audit = workbook.formula_audits(Some(1)).unwrap().remove(0);

        assert_eq!(audit.sheet, "Summary");
        assert_eq!(audit.uncached_values, 1);
        assert_eq!(audit.cached_matches, 1);
        assert_eq!(
            audit.inconsistencies,
            vec![FormulaInconsistency {
                cell: "B1".to_owned(),
                formula: "A1*4".to_owned(),
                cached_value: "999".to_owned(),
                calculated_value: "20".to_owned(),
            }]
        );
    }

    #[test]
    fn reads_xlsx_visual_styles_and_dimensions_from_metadata() {
        let path = temp_file("spread-styled.xlsx");
        let styles_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <fonts count="2">
    <font></font>
    <font><b/><color rgb="FF112233"/></font>
  </fonts>
  <fills count="3">
    <fill><patternFill patternType="none"/></fill>
    <fill><patternFill patternType="gray125"/></fill>
    <fill><patternFill patternType="solid"><fgColor rgb="FFAABBCC"/></patternFill></fill>
  </fills>
  <cellXfs count="2">
    <xf fontId="0" fillId="0" numFmtId="0"/>
    <xf fontId="1" fillId="2" numFmtId="0"><alignment wrapText="1"/></xf>
  </cellXfs>
</styleSheet>"#;
        let sheet_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetFormatPr defaultColWidth="9" defaultRowHeight="18"/>
  <cols><col min="2" max="3" width="20"/></cols>
  <sheetData>
    <row r="4" ht="30"><c r="A4" s="1"/></row>
  </sheetData>
</worksheet>"#;
        write_metadata_xlsx(&path, styles_xml, sheet_xml);

        let metadata = XlsxMetadata::read(&path).unwrap();
        let sheet_metadata = metadata.sheet_metadata("Sheet1");
        let style = metadata.cell_style(3, 0).visual_style;

        assert!(style.bold);
        assert_eq!(style.text_color, Some(0x11_22_33));
        assert_eq!(style.background_color, Some(0xaa_bb_cc));
        assert!(style.wrap_text);
        assert!((sheet_metadata.default_column_width - excel_column_width_to_px(9.0)).abs() < 0.01);
        assert!((sheet_metadata.column_widths[1] - excel_column_width_to_px(20.0)).abs() < 0.01);
        assert!((sheet_metadata.column_widths[2] - excel_column_width_to_px(20.0)).abs() < 0.01);
        assert!((sheet_metadata.default_row_height - points_to_px(18.0)).abs() < 0.01);
        assert!((sheet_metadata.row_heights[3] - points_to_px(30.0)).abs() < 0.01);

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn reads_xlsx_cell_borders_from_metadata() {
        let path = temp_file("spread-bordered.xlsx");
        let styles_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <borders count="3">
    <border/>
    <border>
      <left style="thin"><color rgb="FF000000"/></left>
      <right style="thin"><color rgb="FFFF0000"/></right>
      <top style="none"/>
      <bottom style="thin"/>
    </border>
    <border><left style="thin"/></border>
  </borders>
  <cellXfs count="3">
    <xf borderId="0" fontId="0" fillId="0" numFmtId="0"/>
    <xf borderId="1" fontId="0" fillId="0" numFmtId="0"/>
    <xf borderId="2" fontId="0" fillId="0" numFmtId="0"/>
  </cellXfs>
</styleSheet>"#;
        let sheet_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1"><c r="A1" s="0"/><c r="B1" s="1"/><c r="C1" s="2"/></row>
  </sheetData>
</worksheet>"#;
        write_metadata_xlsx(&path, styles_xml, sheet_xml);

        let metadata = XlsxMetadata::read(&path).unwrap();

        let plain = metadata.cell_style(0, 0).visual_style.borders;
        assert!(!plain.any());

        let full = metadata.cell_style(0, 1).visual_style.borders;
        assert_eq!(full.left, Some(0x00_00_00));
        assert_eq!(full.right, Some(0xff_00_00));
        assert_eq!(full.top, None);
        assert_eq!(full.bottom, Some(0x00_00_00));

        let style_only = metadata.cell_style(0, 2).visual_style.borders;
        assert_eq!(style_only.left, Some(0x00_00_00));
        assert_eq!(style_only.right, None);

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn reads_xlsx_freeze_panes_from_metadata() {
        let path = temp_file("spread-frozen.xlsx");
        let styles_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <cellXfs count="1"><xf numFmtId="0"/></cellXfs>
</styleSheet>"#;
        let sheet_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetViews>
    <sheetView workbookViewId="0">
      <pane xSplit="2" ySplit="3" topLeftCell="C4" activePane="bottomRight" state="frozen"/>
    </sheetView>
  </sheetViews>
  <sheetData><row r="1"><c r="A1"/></row></sheetData>
</worksheet>"#;
        write_metadata_xlsx(&path, styles_xml, sheet_xml);

        let metadata = XlsxMetadata::read(&path).unwrap();
        let sheet_metadata = metadata.sheet_metadata("Sheet1");

        assert_eq!(
            sheet_metadata.freeze,
            SheetFreeze {
                rows: 3,
                columns: 2,
            }
        );

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn empty_cells_display_blank() {
        assert_eq!(display_cell(&Data::Empty, None), "");
        assert_eq!(display_cell(&Data::Int(42), None), "42");
        assert_eq!(display_cell(&Data::String("text".to_owned()), None), "text");
    }

    fn format(code: &str) -> CellDisplayFormat {
        CellDisplayFormat::from_format_code(code).unwrap()
    }

    #[test]
    fn formats_dollar_values() {
        let currency = format("$#,##0.00");

        assert_eq!(currency.format_number(1234.5), "$1,234.50");
        assert_eq!(currency.format_number(-1234.5), "-$1,234.50");
    }

    #[test]
    fn formats_percentage_values() {
        assert_eq!(format("0.0%").format_number(0.152), "15.2%");
        assert_eq!(format("0.00%").format_number(1.137_370_086), "113.74%");
    }

    #[test]
    fn formats_multiplier_values() {
        let one_decimal = format("0.0x");

        assert_eq!(one_decimal.format_number(3.458_193_325), "3.5x");
        assert_eq!(one_decimal.format_number(0.922_833_771_7), "0.9x");
    }

    #[test]
    fn formats_grouping_and_decimals() {
        assert_eq!(format("#,##0").format_number(2213.0), "2,213");
        assert_eq!(format("#,##0.00").format_number(1234.5), "1,234.50");
        assert_eq!(format("#,##0").format_number(0.0), "0");
    }

    #[test]
    fn formats_negative_sections() {
        let parens = format("#,##0;(#,##0)");
        assert_eq!(parens.format_number(2213.0), "2,213");
        assert_eq!(parens.format_number(-2213.0), "(2,213)");

        // A single section gets an automatic leading minus.
        assert_eq!(format("#,##0.0").format_number(-2.5), "-2.5");
    }

    #[test]
    fn formats_zero_section() {
        let with_zero = format("0.0;-0.0;\"--\"");
        assert_eq!(with_zero.format_number(1.5), "1.5");
        assert_eq!(with_zero.format_number(-1.5), "-1.5");
        assert_eq!(with_zero.format_number(0.0), "--");
    }

    #[test]
    fn formats_scientific() {
        assert_eq!(format("0.00E+00").format_number(12345.0), "1.23E+04");
        assert_eq!(format("0.00E+00").format_number(0.0012), "1.20E-03");
    }

    #[test]
    fn formats_scaling_suffixes() {
        assert_eq!(format("#,##0.0,\"k\"").format_number(12345.6), "12.3k");
        assert_eq!(
            format("#,##0.00,,\"M\"").format_number(12_345_678.0),
            "12.35M"
        );
        assert_eq!(format("#,##0,,\"M\"").format_number(5_000_000.0), "5M");
    }

    #[test]
    fn formats_currency_symbols_and_literals() {
        assert_eq!(format("€#,##0").format_number(1000.0), "€1,000");
        assert_eq!(format("[$£-809]#,##0.00").format_number(9.5), "£9.50");
        // A bare locale marker with no symbol emits nothing.
        assert_eq!(format("[$-409]#,##0").format_number(1000.0), "1,000");
        assert_eq!(format("0\" kg\"").format_number(5.0), "5 kg");
    }

    #[test]
    fn rounds_half_away_from_zero() {
        assert_eq!(format("#,##0").format_number(2.5), "3");
        assert_eq!(format("#,##0").format_number(-2.5), "-3");
        assert_eq!(format("#,##0.0").format_number(0.25), "0.3");
    }

    #[test]
    fn formats_dates() {
        let date = (2025u16, 1u8, 1u8, 0u8, 0u8, 0u8, 0u16);
        assert_eq!(
            format("yyyy-mm-dd").format_datetime(0.0, date),
            "2025-01-01"
        );
        assert_eq!(format("mmm yyyy").format_datetime(0.0, date), "Jan 2025");
        assert_eq!(
            format("dd/MM/yyyy").format_datetime(0.0, date),
            "01/01/2025"
        );
        assert_eq!(
            format("mmmm d, yyyy").format_datetime(0.0, date),
            "January 1, 2025"
        );
        // 2025-01-01 is a Wednesday.
        assert_eq!(format("dddd").format_datetime(0.0, date), "Wednesday");
    }

    #[test]
    fn formats_times_and_disambiguates_minute() {
        let afternoon = (2025u16, 6u8, 5u8, 13u8, 5u8, 9u8, 0u16);
        assert_eq!(format("h:mm").format_datetime(0.0, afternoon), "13:05");
        assert_eq!(
            format("h:mm AM/PM").format_datetime(0.0, afternoon),
            "1:05 PM"
        );
        assert_eq!(format("mm:ss").format_datetime(0.0, afternoon), "05:09");

        let midnight = (2025u16, 6u8, 5u8, 0u8, 0u8, 0u8, 0u16);
        assert_eq!(
            format("h:mm AM/PM").format_datetime(0.0, midnight),
            "12:00 AM"
        );
        // Elapsed time uses the raw serial, not wall-clock components.
        assert_eq!(
            format("[h]:mm:ss").format_datetime(1.5, midnight),
            "36:00:00"
        );
    }

    #[test]
    fn distinguishes_datetime_from_numeric_formats() {
        assert!(!format("$#,##0").is_datetime());
        assert!(format("yyyy").is_datetime());
        assert!(format("h:mm:ss").is_datetime());
        // General / bare integer formats are left to the default display path.
        assert_eq!(CellDisplayFormat::from_format_code("General"), None);
        assert_eq!(CellDisplayFormat::from_format_code("0"), None);
    }

    #[test]
    fn selection_summary_counts_cells_and_numeric_values() {
        let sheet = SheetData::new(
            Some("Sheet1".to_owned()),
            vec![
                vec![
                    CellData {
                        value: "1".to_owned(),
                        raw_value: CellRawValue::Number(1.0),
                        ..Default::default()
                    },
                    CellData {
                        value: "text".to_owned(),
                        raw_value: CellRawValue::Text,
                        ..Default::default()
                    },
                ],
                vec![
                    CellData {
                        value: "3".to_owned(),
                        raw_value: CellRawValue::Number(3.0),
                        ..Default::default()
                    },
                    CellData {
                        value: "2026-01-01".to_owned(),
                        raw_value: CellRawValue::DateTime,
                        ..Default::default()
                    },
                ],
            ],
            Vec::new(),
            Vec::new(),
            DEFAULT_COLUMN_WIDTH,
            DEFAULT_ROW_HEIGHT,
        );

        let summary =
            sheet.summary_for_range(CellRange::new(CellCoord::new(0, 0), CellCoord::new(1, 1)));

        assert_eq!(summary.selected_cells, 4);
        assert_eq!(summary.numeric_cells, 2);
        assert!((summary.sum - 4.0).abs() < f64::EPSILON);
        assert_eq!(summary.min, Some(1.0));
        assert_eq!(summary.max, Some(3.0));
    }

    #[test]
    fn summary_for_ranges_dedupes_overlapping_cells() {
        let numeric = |raw: f64| CellData {
            value: format!("{raw}"),
            raw_value: CellRawValue::Number(raw),
            ..Default::default()
        };
        let sheet = SheetData::new(
            Some("Sheet1".to_owned()),
            vec![
                vec![numeric(1.0), numeric(2.0), numeric(3.0)],
                vec![numeric(4.0), numeric(5.0), numeric(6.0)],
                vec![numeric(7.0), numeric(8.0), numeric(9.0)],
            ],
            Vec::new(),
            Vec::new(),
            DEFAULT_COLUMN_WIDTH,
            DEFAULT_ROW_HEIGHT,
        );

        // (0,0)..(1,1) overlaps (1,1)..(2,2) at cell (1,1). The overlap must be
        // counted exactly once.
        let summary = sheet.summary_for_ranges(&[
            CellRange::new(CellCoord::new(0, 0), CellCoord::new(1, 1)),
            CellRange::new(CellCoord::new(1, 1), CellCoord::new(2, 2)),
        ]);
        assert_eq!(summary.selected_cells, 7);
        assert_eq!(summary.numeric_cells, 7);
        // 1+2+4+5 + 6+8+9 (5 is the shared cell, only counted once).
        assert!((summary.sum - 35.0).abs() < f64::EPSILON);
        assert_eq!(summary.min, Some(1.0));
        assert_eq!(summary.max, Some(9.0));

        // Single-range delegates to summary_for_range, no dedupe needed.
        let single =
            sheet.summary_for_ranges(&[CellRange::new(CellCoord::new(0, 0), CellCoord::new(0, 2))]);
        assert_eq!(single.selected_cells, 3);
        assert!((single.sum - 6.0).abs() < f64::EPSILON);

        // Empty input returns the default summary.
        let empty = sheet.summary_for_ranges(&[]);
        assert_eq!(empty, SelectionSummary::default());
    }

    #[test]
    fn common_numeric_format_reflects_uniform_cells_and_rejects_mixes() {
        let currency = format("$#,##0");
        let percentage = format("0.0%");
        let numeric_with = |raw: f64, format: Option<CellDisplayFormat>| CellData {
            value: format!("{raw}"),
            raw_value: CellRawValue::Number(raw),
            display_format: format,
            ..Default::default()
        };
        let text = CellData {
            value: "label".to_owned(),
            raw_value: CellRawValue::Text,
            ..Default::default()
        };

        let sheet = SheetData::new(
            Some("Sheet1".to_owned()),
            vec![
                vec![
                    numeric_with(10.0, Some(currency.clone())),
                    text.clone(),
                    numeric_with(20.0, Some(currency.clone())),
                ],
                vec![
                    numeric_with(0.5, Some(percentage.clone())),
                    numeric_with(30.0, Some(currency.clone())),
                    numeric_with(40.0, None),
                ],
            ],
            Vec::new(),
            Vec::new(),
            DEFAULT_COLUMN_WIDTH,
            DEFAULT_ROW_HEIGHT,
        );

        // Uniform currency cells (text is ignored) → currency.
        let uniform = sheet.common_numeric_format_in_range(CellRange::new(
            CellCoord::new(0, 0),
            CellCoord::new(0, 2),
        ));
        assert_eq!(uniform, Some(currency.clone()));

        // Currency + percentage in the range → no shared format.
        let mixed = sheet.common_numeric_format_in_range(CellRange::new(
            CellCoord::new(0, 0),
            CellCoord::new(1, 1),
        ));
        assert_eq!(mixed, None);

        // Any numeric cell without a format breaks the share too.
        let unformatted_mix = sheet.common_numeric_format_in_range(CellRange::new(
            CellCoord::new(0, 0),
            CellCoord::new(1, 2),
        ));
        assert_eq!(unformatted_mix, None);

        // No numeric cells → None (caller falls back to the default formatter).
        let no_numbers =
            sheet.common_numeric_format_in_range(CellRange::single(CellCoord::new(0, 1)));
        assert_eq!(no_numbers, None);
    }

    #[test]
    fn range_to_tsv_uses_display_values_and_grid_separators() {
        let sheet = SheetData::new(
            Some("Sheet1".to_owned()),
            vec![
                vec![
                    CellData {
                        value: "2026-01-01".to_owned(),
                        raw_value: CellRawValue::DateTime,
                        ..Default::default()
                    },
                    CellData {
                        value: "$1,234.50".to_owned(),
                        raw_value: CellRawValue::Number(1234.5),
                        ..Default::default()
                    },
                ],
                vec![
                    CellData {
                        value: "line\nbreak".to_owned(),
                        raw_value: CellRawValue::Text,
                        ..Default::default()
                    },
                    CellData {
                        value: "15.2%".to_owned(),
                        raw_value: CellRawValue::Number(0.152),
                        ..Default::default()
                    },
                ],
            ],
            Vec::new(),
            Vec::new(),
            DEFAULT_COLUMN_WIDTH,
            DEFAULT_ROW_HEIGHT,
        );

        let copied = sheet.range_to_tsv(CellRange::new(CellCoord::new(1, 1), CellCoord::new(0, 0)));

        assert_eq!(copied, "2026-01-01\t$1,234.50\nline break\t15.2%");
    }

    #[test]
    fn single_cell_tsv_preserves_multiline_text() {
        let sheet = SheetData::new(
            Some("Sheet1".to_owned()),
            vec![vec![CellData {
                value: "line\nbreak".to_owned(),
                raw_value: CellRawValue::Text,
                ..Default::default()
            }]],
            Vec::new(),
            Vec::new(),
            DEFAULT_COLUMN_WIDTH,
            DEFAULT_ROW_HEIGHT,
        );

        let copied = sheet.range_to_tsv(CellRange::single(CellCoord::new(0, 0)));

        assert_eq!(copied, "line\nbreak");
    }

    #[test]
    fn range_to_html_includes_display_values_and_cell_styles() {
        let sheet = SheetData::new(
            Some("Sheet1".to_owned()),
            vec![vec![CellData {
                value: "Ada & <Grace>".to_owned(),
                style: CellStyle {
                    bold: true,
                    background_color: Some(0xaa_bb_cc),
                    text_color: Some(0x11_22_33),
                    wrap_text: false,
                    borders: CellBorders::default(),
                },
                ..Default::default()
            }]],
            vec![80.0],
            vec![28.0],
            DEFAULT_COLUMN_WIDTH,
            DEFAULT_ROW_HEIGHT,
        );

        let copied = sheet.range_to_html(CellRange::single(CellCoord::new(0, 0)));

        assert!(copied.contains("<table"));
        assert!(copied.contains("Ada &amp; &lt;Grace&gt;"));
        assert!(copied.contains("color:#112233;"));
        assert!(copied.contains("background-color:#aabbcc;"));
        assert!(copied.contains("font-weight:bold;"));
        assert!(copied.contains("width:80.00px;"));
        assert!(copied.contains("height:28.00px;"));
    }

    #[test]
    fn sheet_to_pretty_xml_escapes_values_and_formulas() {
        let sheet = SheetData::new(
            Some("Sheet & 1".to_owned()),
            vec![vec![
                CellData {
                    value: "Ada & <Grace>".to_owned(),
                    ..Default::default()
                },
                CellData {
                    value: "2".to_owned(),
                    formula: Some("='Enterprise Revenue'!T45 < 2".to_owned()),
                    raw_value: CellRawValue::Number(2.0),
                    ..Default::default()
                },
            ]],
            Vec::new(),
            Vec::new(),
            DEFAULT_COLUMN_WIDTH,
            DEFAULT_ROW_HEIGHT,
        );

        assert_eq!(
            sheet.to_pretty_xml(),
            concat!(
                "<sheet name=\"Sheet &amp; 1\">\n",
                "  <row_1>\n",
                "    <a>Ada &amp; &lt;Grace&gt;</a>\n",
                "    <b formula=\"'Enterprise Revenue'!T45 &lt; 2\">2</b>\n",
                "  </row_1>\n",
                "</sheet>"
            )
        );
    }

    #[test]
    fn workbook_finds_sheets_by_name_or_one_based_index() {
        let workbook = WorkbookData::new(
            PathBuf::from("book.xlsx"),
            vec![
                SheetData::new(
                    Some("Summary".to_owned()),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    DEFAULT_COLUMN_WIDTH,
                    DEFAULT_ROW_HEIGHT,
                ),
                SheetData::new(
                    Some("Details".to_owned()),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    DEFAULT_COLUMN_WIDTH,
                    DEFAULT_ROW_HEIGHT,
                ),
            ],
        );

        assert_eq!(workbook.sheet_index("Details"), Some(1));
        assert_eq!(workbook.sheet_index("2"), Some(1));
        assert_eq!(workbook.sheet_index("0"), None);
        assert_eq!(workbook.sheet_index("Missing"), None);
    }

    #[test]
    fn cell_range_identifies_selection_edges() {
        let range = CellRange::new(CellCoord::new(1, 1), CellCoord::new(3, 3));

        assert!(range.edge_sides(1, 2).top());
        assert!(range.edge_sides(2, 1).left());
        assert!(range.edge_sides(3, 2).bottom());
        assert!(range.edge_sides(2, 3).right());
        assert!(!range.edge_sides(2, 2).any());
        assert!(!range.edge_sides(4, 2).any());
    }

    fn temp_file(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        env::temp_dir().join(format!("{nanos}-{name}"))
    }

    fn write_metadata_xlsx(path: &Path, styles_xml: &str, sheet_xml: &str) {
        let file = File::create(path).unwrap();
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default();

        write_zip_entry(
            &mut zip,
            "xl/workbook.xml",
            r#"<workbook xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
            options,
        );
        write_zip_entry(
            &mut zip,
            "xl/_rels/workbook.xml.rels",
            r#"<Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/></Relationships>"#,
            options,
        );
        write_zip_entry(&mut zip, "xl/styles.xml", styles_xml, options);
        write_zip_entry(&mut zip, "xl/worksheets/sheet1.xml", sheet_xml, options);
        zip.finish().unwrap();
    }

    fn write_parquet_file(path: &Path) {
        let schema = Arc::new(Schema::new(vec![
            Field::new("name", DataType::Utf8, false),
            Field::new("score", DataType::Int64, false),
            Field::new("active", DataType::Boolean, false),
        ]));
        let batch = RecordBatch::try_new(
            schema.clone(),
            vec![
                Arc::new(StringArray::from(vec!["Ada", "Grace", "Linus"])),
                Arc::new(Int64Array::from(vec![10, 20, 30])),
                Arc::new(BooleanArray::from(vec![true, false, true])),
            ],
        )
        .unwrap();
        let props = WriterProperties::builder()
            .set_max_row_group_size(2)
            .build();
        let file = File::create(path).unwrap();
        let mut writer = ArrowWriter::try_new(file, schema, Some(props)).unwrap();
        writer.write(&batch).unwrap();
        writer.close().unwrap();
    }

    fn write_zip_entry(
        zip: &mut ZipWriter<File>,
        name: &str,
        contents: &str,
        options: SimpleFileOptions,
    ) {
        zip.start_file(name, options).unwrap();
        zip.write_all(contents.as_bytes()).unwrap();
    }

    fn search_sheet(rows: Vec<Vec<CellData>>) -> SheetData {
        SheetData::new(
            Some("Sheet1".to_owned()),
            rows,
            Vec::new(),
            Vec::new(),
            DEFAULT_COLUMN_WIDTH,
            DEFAULT_ROW_HEIGHT,
        )
    }

    fn text_cell(value: &str) -> CellData {
        CellData {
            value: value.to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn find_match_is_case_insensitive() {
        let sheet = search_sheet(vec![
            vec![text_cell("Apple"), text_cell("Banana")],
            vec![text_cell("hello"), text_cell("WORLD")],
        ]);
        let found = find_next_match(
            &sheet,
            CellCoord::new(0, 0),
            "world",
            SearchDirection::Forward,
        );
        assert_eq!(found, Some(CellCoord::new(1, 1)));
    }

    #[test]
    fn find_match_searches_formula_in_addition_to_value() {
        let sheet = search_sheet(vec![vec![CellData {
            value: "12".to_owned(),
            formula: Some("=SUM(A1:A2)".to_owned()),
            ..Default::default()
        }]]);
        let found = find_next_match(
            &sheet,
            CellCoord::new(0, 0),
            "sum",
            SearchDirection::Forward,
        );
        assert_eq!(found, Some(CellCoord::new(0, 0)));
    }

    #[test]
    fn find_next_skips_starting_cell() {
        let sheet = search_sheet(vec![
            vec![text_cell("foo"), text_cell("bar")],
            vec![text_cell("baz"), text_cell("foo")],
        ]);
        let found = find_next_match(
            &sheet,
            CellCoord::new(0, 0),
            "foo",
            SearchDirection::Forward,
        );
        assert_eq!(found, Some(CellCoord::new(1, 1)));
    }

    #[test]
    fn find_next_wraps_around() {
        let sheet = search_sheet(vec![
            vec![text_cell("foo"), text_cell("bar")],
            vec![text_cell("baz"), text_cell("qux")],
        ]);
        let found = find_next_match(
            &sheet,
            CellCoord::new(1, 1),
            "foo",
            SearchDirection::Forward,
        );
        assert_eq!(found, Some(CellCoord::new(0, 0)));
    }

    #[test]
    fn find_previous_walks_backwards() {
        let sheet = search_sheet(vec![
            vec![text_cell("foo"), text_cell("bar"), text_cell("baz")],
            vec![text_cell("a"), text_cell("b"), text_cell("c")],
            vec![text_cell("x"), text_cell("y"), text_cell("foo")],
        ]);
        let found = find_next_match(
            &sheet,
            CellCoord::new(1, 1),
            "foo",
            SearchDirection::Backward,
        );
        assert_eq!(found, Some(CellCoord::new(0, 0)));
    }

    #[test]
    fn find_returns_none_when_no_match() {
        let sheet = search_sheet(vec![vec![text_cell("foo"), text_cell("bar")]]);
        let found = find_next_match(
            &sheet,
            CellCoord::new(0, 0),
            "zzz",
            SearchDirection::Forward,
        );
        assert_eq!(found, None);
    }

    #[test]
    fn find_returns_none_for_empty_query() {
        let sheet = search_sheet(vec![vec![text_cell("foo")]]);
        let found = find_next_match(&sheet, CellCoord::new(0, 0), "", SearchDirection::Forward);
        assert_eq!(found, None);
    }

    #[test]
    fn find_returns_none_for_empty_sheet() {
        let sheet = search_sheet(Vec::new());
        let found = find_next_match(
            &sheet,
            CellCoord::new(0, 0),
            "foo",
            SearchDirection::Forward,
        );
        assert_eq!(found, None);
    }
}
