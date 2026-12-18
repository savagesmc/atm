use ratatui::style::Style;
use ratatui::text::Line;

use crate::ui::render::{build_styled_line, PreparedLine};

pub(crate) type StyledCell = (char, Style, usize);

#[derive(Debug, Clone)]
pub(crate) struct ReformattedTable {
    pub(crate) consumed: usize,
    pub(crate) rows: Vec<(Line<'static>, String)>,
}

#[derive(Debug, Clone)]
pub(crate) enum TableScan {
    NotATable,
    FitsAsIs { consumed: usize },
    Reformatted(ReformattedTable),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BorderKind {
    Top,
    Mid,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BorderStyle {
    Light,
    Rounded,
    Double,
    DoubleMid,
}

impl BorderStyle {
    fn glyphs(self, kind: BorderKind) -> (char, char, char) {
        match (self, kind) {
            (Self::Light, BorderKind::Top) => ('┌', '┐', '┬'),
            (Self::Light, BorderKind::Mid) => ('├', '┤', '┼'),
            (Self::Light, BorderKind::Bottom) => ('└', '┘', '┴'),
            (Self::Rounded, BorderKind::Top) => ('╭', '╮', '┬'),
            (Self::Rounded, BorderKind::Mid) => ('├', '┤', '┼'),
            (Self::Rounded, BorderKind::Bottom) => ('╰', '╯', '┴'),
            (Self::Double, BorderKind::Top) => ('╔', '╗', '╦'),
            (Self::Double, BorderKind::Mid) => ('╠', '╣', '╬'),
            (Self::Double, BorderKind::Bottom) => ('╚', '╝', '╩'),
            (Self::DoubleMid, BorderKind::Top) => ('╔', '╗', '╦'),
            (Self::DoubleMid, BorderKind::Mid) => ('╞', '╡', '╪'),
            (Self::DoubleMid, BorderKind::Bottom) => ('╚', '╝', '╩'),
        }
    }
}

#[derive(Debug, Clone)]
struct TableBorderRow {
    style: BorderStyle,
    kind: BorderKind,
    col_count: usize,
    rule_char: char,
    border_style: Style,
}

#[derive(Debug, Clone)]
struct TableDataRow {
    cells_per_col: Vec<Vec<StyledCell>>,
    border_char: char,
    border_style: Style,
}

impl TableDataRow {
    fn col_count(&self) -> usize {
        self.cells_per_col.len()
    }

    fn has_any_content(&self) -> bool {
        self.cells_per_col.iter().any(|col| !col.is_empty())
    }
}

#[derive(Debug, Clone)]
enum TableRow {
    Border(TableBorderRow),
    Data(TableDataRow),
}

impl TableRow {
    fn col_count(&self) -> usize {
        match self {
            Self::Border(row) => row.col_count,
            Self::Data(row) => row.col_count(),
        }
    }
}

struct ParsedBoxedTable {
    consumed: usize,
    leading_spaces: usize,
    col_count: usize,
    exceeds_max_width: bool,
    rows: Vec<TableRow>,
}

struct TableLayout {
    indent: usize,
    cell_pad: usize,
    col_widths: Vec<usize>,
}

/// Scans `lines` from index 0 for a contiguous Unicode boxed table and reformats it
/// if any row exceeds `max_width`.
pub(crate) fn scan_boxed_table(lines: &[PreparedLine], max_width: usize) -> TableScan {
    if max_width == 0 {
        return TableScan::NotATable;
    }

    let Some(parsed) = try_parse_boxed_table(lines, max_width) else {
        return TableScan::NotATable;
    };

    if !parsed.exceeds_max_width {
        return TableScan::FitsAsIs {
            consumed: parsed.consumed,
        };
    }

    let logical_rows = merge_continuation_rows(parsed.rows, parsed.col_count);
    let Some(layout) = allocate_column_widths(
        &logical_rows,
        parsed.col_count,
        parsed.leading_spaces,
        max_width,
    ) else {
        return TableScan::NotATable;
    };

    let rendered = render_table(&logical_rows, &layout);
    TableScan::Reformatted(ReformattedTable {
        consumed: parsed.consumed,
        rows: rendered,
    })
}

/// Convenience wrapper returning `Some(ReformattedTable)` only when a wide boxed table
/// starting at `lines[0]` is parsed and reformatted.
#[allow(dead_code)]
pub(crate) fn try_reformat_boxed_table(
    lines: &[PreparedLine],
    max_width: usize,
) -> Option<ReformattedTable> {
    match scan_boxed_table(lines, max_width) {
        TableScan::Reformatted(table) => Some(table),
        TableScan::NotATable | TableScan::FitsAsIs { .. } => None,
    }
}

fn try_parse_boxed_table(lines: &[PreparedLine], max_width: usize) -> Option<ParsedBoxedTable> {
    let first_line = lines.first()?;
    let first_row = classify_row(first_line)?;

    let leading_spaces = first_line.leading_spaces;
    let col_count = first_row.col_count();
    if col_count == 0 {
        return None;
    }

    let mut rows = Vec::new();
    let mut has_border = false;
    let mut has_data = false;
    let mut exceeds_max_width = false;

    for line in lines {
        if line.is_blank || line.leading_spaces != leading_spaces {
            break;
        }
        let Some(row) = classify_row(line) else {
            break;
        };
        if row.col_count() != col_count {
            break;
        }
        if matches!(
            row,
            TableRow::Border(TableBorderRow {
                kind: BorderKind::Top,
                ..
            })
        ) && !rows.is_empty()
        {
            break;
        }

        let is_bottom = matches!(
            row,
            TableRow::Border(TableBorderRow {
                kind: BorderKind::Bottom,
                ..
            })
        );
        match &row {
            TableRow::Border(_) => has_border = true,
            TableRow::Data(_) => has_data = true,
        }
        if line.visual_width > max_width {
            exceeds_max_width = true;
        }
        rows.push(row);

        if is_bottom {
            break;
        }
    }

    if rows.len() < 3 || !has_border || !has_data {
        return None;
    }

    Some(ParsedBoxedTable {
        consumed: rows.len(),
        leading_spaces,
        col_count,
        exceeds_max_width,
        rows,
    })
}

fn classify_row(line: &PreparedLine) -> Option<TableRow> {
    if line.is_blank {
        return None;
    }
    let trimmed = line.cells.get(line.leading_spaces..)?;
    if trimmed.len() < 3 {
        return None;
    }
    if let Some(border) = classify_border_row(trimmed) {
        return Some(TableRow::Border(border));
    }
    classify_data_row(trimmed).map(TableRow::Data)
}

fn classify_border_row(trimmed: &[StyledCell]) -> Option<TableBorderRow> {
    let first = trimmed.first()?.0;
    let last = trimmed.last()?.0;

    let (style, kind, expected_junction, default_rule) = match (first, last) {
        ('┌', '┐') => (BorderStyle::Light, BorderKind::Top, '┬', '─'),
        ('╭', '╮') => (BorderStyle::Rounded, BorderKind::Top, '┬', '─'),
        ('╔', '╗') => (BorderStyle::Double, BorderKind::Top, '╦', '═'),
        ('├', '┤') => (BorderStyle::Light, BorderKind::Mid, '┼', '─'),
        ('╠', '╣') => (BorderStyle::Double, BorderKind::Mid, '╬', '═'),
        ('╞', '╡') => (BorderStyle::DoubleMid, BorderKind::Mid, '╪', '═'),
        ('└', '┘') => (BorderStyle::Light, BorderKind::Bottom, '┴', '─'),
        ('╰', '╯') => (BorderStyle::Rounded, BorderKind::Bottom, '┴', '─'),
        ('╚', '╝') => (BorderStyle::Double, BorderKind::Bottom, '╩', '═'),
        _ => return None,
    };

    let interior = &trimmed[1..trimmed.len() - 1];
    let mut junction_count = 0usize;
    let mut rule_char: Option<char> = None;
    let mut segment_rules = 0usize;

    for &(ch, _, _) in interior {
        if matches!(ch, '─' | '━' | '═') {
            if rule_char.is_none() {
                rule_char = Some(ch);
            }
            segment_rules += 1;
        } else if ch == expected_junction {
            if segment_rules == 0 {
                return None;
            }
            junction_count += 1;
            segment_rules = 0;
        } else {
            return None;
        }
    }

    if segment_rules == 0 {
        return None;
    }

    Some(TableBorderRow {
        style,
        kind,
        col_count: junction_count + 1,
        rule_char: rule_char.unwrap_or(default_rule),
        border_style: trimmed[0].1,
    })
}

fn classify_data_row(trimmed: &[StyledCell]) -> Option<TableDataRow> {
    let first = trimmed.first()?.0;
    let last = trimmed.last()?.0;
    if first != last || !matches!(first, '│' | '┃' | '║') {
        return None;
    }

    let border_char = first;
    let border_style = trimmed[0].1;
    let interior = &trimmed[1..trimmed.len() - 1];

    let mut cells_per_col = Vec::new();
    let mut seg_start = 0usize;
    for (idx, cell) in interior.iter().enumerate() {
        if cell.0 == border_char {
            cells_per_col.push(trim_cell_spaces(&interior[seg_start..idx]));
            seg_start = idx + 1;
        }
    }
    cells_per_col.push(trim_cell_spaces(&interior[seg_start..]));

    Some(TableDataRow {
        cells_per_col,
        border_char,
        border_style,
    })
}

fn trim_cell_spaces(slice: &[StyledCell]) -> Vec<StyledCell> {
    let start = slice.iter().take_while(|c| c.0 == ' ').count();
    let end = slice[start..]
        .iter()
        .rev()
        .take_while(|c| c.0 == ' ')
        .count();
    slice[start..slice.len() - end].to_vec()
}

fn merge_continuation_rows(rows: Vec<TableRow>, col_count: usize) -> Vec<TableRow> {
    let mid_border_count = rows
        .iter()
        .filter(|row| {
            matches!(
                row,
                TableRow::Border(TableBorderRow {
                    kind: BorderKind::Mid,
                    ..
                })
            )
        })
        .count();
    let uses_row_dividers = mid_border_count >= 2;

    let mut out: Vec<TableRow> = Vec::with_capacity(rows.len());
    for row in rows {
        match row {
            TableRow::Border(border) => out.push(TableRow::Border(border)),
            TableRow::Data(data) => {
                let should_merge = match out.last() {
                    Some(TableRow::Data(prev))
                        if prev.has_any_content() && data.has_any_content() =>
                    {
                        uses_row_dividers
                            || (col_count >= 2
                                && data.cells_per_col[0].is_empty()
                                && !prev.cells_per_col[0].is_empty())
                    }
                    _ => false,
                };

                if should_merge {
                    if let Some(TableRow::Data(prev)) = out.last_mut() {
                        merge_data_row_into(prev, data);
                    }
                } else {
                    out.push(TableRow::Data(data));
                }
            }
        }
    }

    out
}

fn merge_data_row_into(prev: &mut TableDataRow, next: TableDataRow) {
    for (prev_col, next_col) in prev.cells_per_col.iter_mut().zip(next.cells_per_col) {
        if next_col.is_empty() {
            continue;
        }
        if prev_col.is_empty() {
            *prev_col = next_col;
            continue;
        }
        let sep_style = prev_col.last().map(|c| c.1).unwrap_or_else(|| Style {
            bg: prev.border_style.bg,
            ..Style::default()
        });
        prev_col.push((' ', sep_style, 1));
        prev_col.extend(next_col);
    }
}

fn allocate_column_widths(
    rows: &[TableRow],
    col_count: usize,
    leading_spaces: usize,
    max_width: usize,
) -> Option<TableLayout> {
    let indent = leading_spaces.min(max_width / 4);
    let table_budget = max_width.saturating_sub(indent);
    let border_overhead = col_count + 1;

    if table_budget < border_overhead + col_count {
        return None;
    }

    let mut natural_w = vec![1usize; col_count];
    let mut min_w = vec![1usize; col_count];

    for row in rows {
        let TableRow::Data(data) = row else {
            continue;
        };
        for (k, col_cells) in data.cells_per_col.iter().enumerate() {
            let mut width = 0usize;
            for &(_, _, w) in col_cells {
                width += w;
                if w > min_w[k] {
                    min_w[k] = w;
                }
            }
            if width > natural_w[k] {
                natural_w[k] = width;
            }
        }
    }

    let min_total: usize = min_w.iter().sum();
    if table_budget < border_overhead + min_total {
        return None;
    }

    let cell_pad = if table_budget >= border_overhead + 3 * col_count
        && table_budget >= border_overhead + 2 * col_count + min_total
    {
        1
    } else {
        0
    };

    let content_budget = table_budget - border_overhead - 2 * cell_pad * col_count;
    let mut col_widths = natural_w;
    let mut total_w: usize = col_widths.iter().sum();

    while total_w > content_budget {
        let mut best_idx: Option<usize> = None;
        let mut best_w = 0usize;
        for k in 0..col_count {
            if col_widths[k] > min_w[k] && col_widths[k] >= best_w {
                best_w = col_widths[k];
                best_idx = Some(k);
            }
        }
        let Some(idx) = best_idx else {
            break;
        };
        col_widths[idx] -= 1;
        total_w -= 1;
    }

    Some(TableLayout {
        indent,
        cell_pad,
        col_widths,
    })
}

fn render_table(rows: &[TableRow], layout: &TableLayout) -> Vec<(Line<'static>, String)> {
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        match row {
            TableRow::Border(border) => out.push(render_border_row(border, layout)),
            TableRow::Data(data) => render_data_row(data, layout, &mut out),
        }
    }
    out
}

fn render_border_row(border: &TableBorderRow, layout: &TableLayout) -> (Line<'static>, String) {
    let (left, right, junction) = border.style.glyphs(border.kind);
    let pad_style = Style {
        bg: border.border_style.bg,
        ..Style::default()
    };

    let mut cells: Vec<StyledCell> = Vec::new();
    for _ in 0..layout.indent {
        cells.push((' ', pad_style, 1));
    }
    cells.push((left, border.border_style, 1));
    for (k, &col_w) in layout.col_widths.iter().enumerate() {
        if k > 0 {
            cells.push((junction, border.border_style, 1));
        }
        for _ in 0..(col_w + 2 * layout.cell_pad) {
            cells.push((border.rule_char, border.border_style, 1));
        }
    }
    cells.push((right, border.border_style, 1));

    build_styled_line(&cells)
}

fn render_data_row(
    data: &TableDataRow,
    layout: &TableLayout,
    out: &mut Vec<(Line<'static>, String)>,
) {
    let wrapped_cols: Vec<Vec<Vec<StyledCell>>> = data
        .cells_per_col
        .iter()
        .zip(&layout.col_widths)
        .map(|(col_cells, &col_w)| wrap_cell_cells(col_cells, col_w))
        .collect();

    let row_height = wrapped_cols.iter().map(Vec::len).max().unwrap_or(1).max(1);

    let pad_style = Style {
        bg: data.border_style.bg,
        ..Style::default()
    };

    for sub_row in 0..row_height {
        let mut cells: Vec<StyledCell> = Vec::new();
        for _ in 0..layout.indent {
            cells.push((' ', pad_style, 1));
        }
        cells.push((data.border_char, data.border_style, 1));

        for (k, &col_w) in layout.col_widths.iter().enumerate() {
            if k > 0 {
                cells.push((data.border_char, data.border_style, 1));
            }
            for _ in 0..layout.cell_pad {
                cells.push((' ', pad_style, 1));
            }
            let sub_line = wrapped_cols[k]
                .get(sub_row)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let sub_width: usize = sub_line.iter().map(|c| c.2).sum();
            cells.extend_from_slice(sub_line);
            for _ in 0..col_w.saturating_sub(sub_width) {
                cells.push((' ', pad_style, 1));
            }
            for _ in 0..layout.cell_pad {
                cells.push((' ', pad_style, 1));
            }
        }

        cells.push((data.border_char, data.border_style, 1));
        out.push(build_styled_line(&cells));
    }
}

fn wrap_cell_cells(cells: &[StyledCell], col_w: usize) -> Vec<Vec<StyledCell>> {
    if cells.is_empty() || col_w == 0 {
        return vec![Vec::new()];
    }

    let total_width: usize = cells.iter().map(|c| c.2).sum();
    if total_width <= col_w {
        return vec![cells.to_vec()];
    }

    let mut lines: Vec<Vec<StyledCell>> = Vec::new();
    let mut cur_line: Vec<StyledCell> = Vec::new();
    let mut cur_w = 0usize;
    let mut pending_spaces: Vec<StyledCell> = Vec::new();

    let mut idx = 0usize;
    while idx < cells.len() {
        if cells[idx].0 == ' ' {
            while idx < cells.len() && cells[idx].0 == ' ' {
                pending_spaces.push(cells[idx]);
                idx += 1;
            }
            continue;
        }

        let word_start = idx;
        let mut word_w = 0usize;
        while idx < cells.len() && cells[idx].0 != ' ' {
            word_w += cells[idx].2;
            idx += 1;
        }
        let word = &cells[word_start..idx];

        if cur_line.is_empty() {
            pending_spaces.clear();
            push_word_onto_empty_line(word, word_w, col_w, &mut lines, &mut cur_line, &mut cur_w);
            continue;
        }

        let space_w: usize = pending_spaces.iter().map(|c| c.2).sum();
        if cur_w + space_w + word_w <= col_w {
            cur_line.append(&mut pending_spaces);
            cur_line.extend_from_slice(word);
            cur_w += space_w + word_w;
        } else {
            lines.push(std::mem::take(&mut cur_line));
            cur_w = 0;
            pending_spaces.clear();
            push_word_onto_empty_line(word, word_w, col_w, &mut lines, &mut cur_line, &mut cur_w);
        }
    }

    if !cur_line.is_empty() || lines.is_empty() {
        lines.push(cur_line);
    }

    lines
}

fn push_word_onto_empty_line(
    word: &[StyledCell],
    word_w: usize,
    col_w: usize,
    lines: &mut Vec<Vec<StyledCell>>,
    cur_line: &mut Vec<StyledCell>,
    cur_w: &mut usize,
) {
    if word_w <= col_w {
        cur_line.extend_from_slice(word);
        *cur_w = word_w;
        return;
    }

    for &cell in word {
        let w = cell.2;
        if w == 0 {
            cur_line.push(cell);
            continue;
        }
        if *cur_w + w <= col_w || cur_line.is_empty() {
            cur_line.push(cell);
            *cur_w += w;
        } else {
            lines.push(std::mem::take(cur_line));
            cur_line.push(cell);
            *cur_w = w;
        }
    }
}
