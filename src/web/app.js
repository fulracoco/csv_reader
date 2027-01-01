"use strict";

const ROW_HEIGHT = 34;
const HEADER_HEIGHT = 38;
const ROW_NUMBER_WIDTH = 68;
const MIN_COLUMN_WIDTH = 104;
const MAX_COLUMN_WIDTH = 440;
const ROW_OVERSCAN = 12;
const COLUMN_OVERSCAN = 2;
const MAX_SCROLL_EXTENT = 12_000_000;
const textMeasureContext = document.createElement("canvas").getContext("2d");
textMeasureContext.font = '12px "Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif';

const state = {
  file: null,
  selected: null,
  editingOriginal: "",
  renderToken: 0,
  renderScheduled: false,
  rowFetchController: null,
  rowCache: null,
  rowScale: 1,
  colScale: 1,
  baseColumnWidths: [],
  columnWidths: [],
  columnOffsets: new Float64Array(1),
  columnLayoutDirty: true,
  layoutViewportWidth: 0,
};

const $ = (selector) => document.querySelector(selector);
const elements = {
  fileInput: $("#fileInput"),
  openButton: $("#openButton"),
  emptyOpenButton: $("#emptyOpenButton"),
  exportButton: $("#exportButton"),
  emptyState: $("#emptyState"),
  dataView: $("#dataView"),
  dropZone: $("#dropZone"),
  fileName: $("#fileName"),
  fileStats: $("#fileStats"),
  encodingStatus: $("#encodingStatus"),
  viewStatus: $("#viewStatus"),
  searchForm: $("#searchForm"),
  searchInput: $("#searchInput"),
  searchColumn: $("#searchColumn"),
  caseSensitive: $("#caseSensitive"),
  searchButton: $("#searchButton"),
  searchCount: $("#searchCount"),
  searchResults: $("#searchResults"),
  tableViewport: $("#tableViewport"),
  tableCanvas: $("#tableCanvas"),
  tableHeader: $("#tableHeader"),
  rowsLayer: $("#rowsLayer"),
  cellAddress: $("#cellAddress"),
  cellValue: $("#cellValue"),
  copyButton: $("#copyButton"),
  editButton: $("#editButton"),
  editActions: $("#editActions"),
  cancelEditButton: $("#cancelEditButton"),
  saveEditButton: $("#saveEditButton"),
  exportDialog: $("#exportDialog"),
  exportForm: $("#exportForm"),
  exportStart: $("#exportStart"),
  exportEnd: $("#exportEnd"),
  exportColumns: $("#exportColumns"),
  closeExportButton: $("#closeExportButton"),
  cancelExportButton: $("#cancelExportButton"),
  busyOverlay: $("#busyOverlay"),
  busyText: $("#busyText"),
  toast: $("#toast"),
};

let toastTimer;

function setBusy(active, text = "处理中…") {
  elements.busyText.textContent = text;
  elements.busyOverlay.hidden = !active;
}

function notify(message, isError = false) {
  clearTimeout(toastTimer);
  elements.toast.textContent = message;
  elements.toast.classList.toggle("error", isError);
  elements.toast.classList.add("visible");
  toastTimer = setTimeout(() => elements.toast.classList.remove("visible"), 3200);
}

async function api(url, options = {}) {
  const response = await fetch(url, options);
  const contentType = response.headers.get("content-type") || "";
  const body = contentType.includes("application/json") ? await response.json() : await response.text();
  if (!response.ok) {
    throw new Error(body?.error || body || `请求失败：${response.status}`);
  }
  return body;
}

function formatBytes(bytes) {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value >= 10 || unit === 0 ? value.toFixed(0) : value.toFixed(1)} ${units[unit]}`;
}

async function uploadFile(file) {
  if (!file) return;
  const form = new FormData();
  form.append("file", file, file.name);
  setBusy(true, `正在上传并索引 ${file.name}…`);
  try {
    const metadata = await api("/api/files", { method: "POST", body: form });
    openDataset(metadata);
    notify("文件已打开");
  } catch (error) {
    notify(error.message, true);
  } finally {
    setBusy(false);
    elements.fileInput.value = "";
  }
}

function openDataset(metadata) {
  if (state.rowFetchController) {
    state.rowFetchController.abort();
    state.rowFetchController = null;
  }
  state.file = metadata;
  state.selected = null;
  state.rowCache = null;
  state.renderToken += 1;
  elements.emptyState.hidden = true;
  elements.dataView.hidden = false;
  elements.exportButton.disabled = metadata.row_count === 0;
  elements.fileName.textContent = metadata.file_name;
  elements.fileName.title = metadata.file_name;
  elements.fileStats.textContent = `${metadata.row_count.toLocaleString()} 行 · ${metadata.column_count.toLocaleString()} 列 · ${formatBytes(metadata.file_size)}`;
  elements.encodingStatus.textContent = metadata.encoding;
  elements.searchResults.innerHTML = '<p class="placeholder">输入关键词后开始搜索</p>';
  elements.searchCount.textContent = "";
  resetCellDetail();
  populateColumnSelect();
  initializeColumnWidths();
  configureCanvas();
  elements.tableViewport.scrollTo({ top: 0, left: 0 });
  requestAnimationFrame(renderViewport);
}

function measuredColumnWidth(value, header = false) {
  const text = String(value ?? "");
  const preview = text.length > 240 ? `${text.slice(0, 240)}…` : text;
  const padding = header ? 50 : 26;
  return Math.min(MAX_COLUMN_WIDTH, Math.max(MIN_COLUMN_WIDTH, Math.ceil(textMeasureContext.measureText(preview).width) + padding));
}

function initializeColumnWidths() {
  state.baseColumnWidths = state.file.headers.map((header) => measuredColumnWidth(header, true));
  state.baseColumnWidths.length = state.file.column_count;
  for (let index = 0; index < state.baseColumnWidths.length; index += 1) {
    if (!Number.isFinite(state.baseColumnWidths[index])) state.baseColumnWidths[index] = MIN_COLUMN_WIDTH;
  }
  state.columnLayoutDirty = true;
}

function rebuildColumnLayout() {
  const count = state.file?.column_count || 0;
  const availableWidth = Math.max(0, elements.tableViewport.clientWidth - ROW_NUMBER_WIDTH);
  const baseTotal = state.baseColumnWidths.reduce((total, width) => total + width, 0);
  const extraPerColumn = count > 0 && baseTotal < availableWidth ? (availableWidth - baseTotal) / count : 0;
  state.columnWidths = state.baseColumnWidths.map((width) => width + extraPerColumn);
  const offsets = new Float64Array(count + 1);
  for (let index = 0; index < count; index += 1) offsets[index + 1] = offsets[index] + state.columnWidths[index];
  state.columnOffsets = offsets;
  state.columnLayoutDirty = false;
  state.layoutViewportWidth = elements.tableViewport.clientWidth;
}

function updateColumnMeasurements(rows, firstCol) {
  let changed = false;
  rows.forEach((row) => {
    row.cells.forEach((value, offset) => {
      const column = firstCol + offset;
      const measured = measuredColumnWidth(value);
      if (measured > state.baseColumnWidths[column]) {
        state.baseColumnWidths[column] = measured;
        changed = true;
      }
    });
  });
  if (changed) state.columnLayoutDirty = true;
  return changed;
}

function findColumnAt(logicalOffset) {
  const count = state.file?.column_count || 0;
  if (count === 0) return 0;
  const bounded = Math.max(0, Math.min(logicalOffset, state.columnOffsets[count] - 1));
  let low = 0;
  let high = count;
  while (low < high) {
    const middle = Math.floor((low + high) / 2);
    if (state.columnOffsets[middle + 1] <= bounded) low = middle + 1;
    else high = middle;
  }
  return Math.min(low, count - 1);
}

function visibleColumnRange(logicalLeft, viewportWidth) {
  const count = state.file.column_count;
  if (count === 0) return { visibleCol: 0, firstCol: 0, colCount: 0, fractionalLeft: 0 };
  const visibleCol = findColumnAt(logicalLeft);
  const firstCol = Math.max(0, visibleCol - COLUMN_OVERSCAN);
  const targetWidth = viewportWidth + MAX_COLUMN_WIDTH * COLUMN_OVERSCAN * 2;
  let endCol = firstCol;
  while (
    endCol < count
    && endCol - firstCol < 80
    && state.columnOffsets[endCol] - state.columnOffsets[firstCol] < targetWidth
  ) {
    endCol += 1;
  }
  return {
    visibleCol,
    firstCol,
    colCount: Math.max(1, endCol - firstCol),
    fractionalLeft: logicalLeft - state.columnOffsets[visibleCol],
  };
}

function populateColumnSelect() {
  elements.searchColumn.replaceChildren(new Option("全部列", ""));
  state.file.headers.forEach((header, index) => {
    elements.searchColumn.add(new Option(`${index + 1}. ${header || "未命名列"}`, String(index)));
  });
}

function configureCanvas() {
  if (!state.file) return;
  if (state.columnLayoutDirty || state.layoutViewportWidth !== elements.tableViewport.clientWidth) rebuildColumnLayout();
  const logicalHeight = state.file.row_count * ROW_HEIGHT;
  const logicalWidth = state.columnOffsets[state.file.column_count] || 0;
  const physicalHeight = Math.min(logicalHeight, MAX_SCROLL_EXTENT);
  const physicalWidth = Math.min(logicalWidth, MAX_SCROLL_EXTENT);
  state.rowScale = logicalHeight > 0 ? Math.max(1, logicalHeight / Math.max(1, physicalHeight)) : 1;
  state.colScale = logicalWidth > 0 ? Math.max(1, logicalWidth / Math.max(1, physicalWidth)) : 1;
  elements.tableCanvas.style.height = `${Math.max(elements.tableViewport.clientHeight, HEADER_HEIGHT + physicalHeight)}px`;
  elements.tableCanvas.style.width = `${Math.max(elements.tableViewport.clientWidth, ROW_NUMBER_WIDTH + physicalWidth)}px`;
}

function scheduleRender() {
  if (state.renderScheduled) return;
  state.renderScheduled = true;
  requestAnimationFrame(() => {
    state.renderScheduled = false;
    renderViewport();
  });
}

async function renderViewport() {
  if (!state.file) return;
  configureCanvas();
  const viewport = elements.tableViewport;
  const bodyScrollTop = viewport.scrollTop;
  const bodyScrollLeft = viewport.scrollLeft;
  const logicalTop = bodyScrollTop * state.rowScale;
  const logicalLeft = bodyScrollLeft * state.colScale;
  const visibleRow = Math.floor(logicalTop / ROW_HEIGHT);
  const firstRow = Math.max(0, visibleRow - ROW_OVERSCAN);
  const rowCount = Math.min(
    500,
    state.file.row_count - firstRow,
    Math.ceil(viewport.clientHeight / ROW_HEIGHT) + ROW_OVERSCAN * 2 + 2,
  );
  const horizontal = visibleColumnRange(logicalLeft, viewport.clientWidth);
  const { firstCol, colCount } = horizontal;
  renderHeader(firstCol, colCount, horizontal.visibleCol, horizontal.fractionalLeft);
  if (rowCount <= 0 || colCount <= 0) {
    elements.rowsLayer.replaceChildren();
    return;
  }

  const token = ++state.renderToken;
  const cached = state.rowCache;
  if (
    cached
    && cached.fileId === state.file.id
    && firstRow >= cached.firstRow
    && firstRow + rowCount <= cached.firstRow + cached.rows.length
    && firstCol === cached.firstCol
    && colCount === cached.colCount
  ) {
    const sliceOffset = firstRow - cached.firstRow;
    const rowsSlice = cached.rows.slice(sliceOffset, sliceOffset + rowCount);
    renderRows(
      rowsSlice,
      firstRow,
      firstCol,
      visibleRow,
      logicalTop % ROW_HEIGHT,
      horizontal.visibleCol,
      horizontal.fractionalLeft,
    );
    const lastRow = Math.min(state.file.row_count, firstRow + rowsSlice.length);
    elements.viewStatus.textContent = `显示第 ${(firstRow + 1).toLocaleString()}–${lastRow.toLocaleString()} 行`;
    return;
  }

  if (state.rowFetchController) state.rowFetchController.abort();
  const controller = new AbortController();
  state.rowFetchController = controller;

  try {
    const data = await api(
      `/api/files/${state.file.id}/rows?start=${firstRow}&count=${rowCount}&col_start=${firstCol}&col_count=${colCount}`,
      { signal: controller.signal },
    );
    if (token !== state.renderToken) return;
    state.rowCache = {
      fileId: state.file.id,
      firstRow,
      firstCol,
      colCount,
      rows: data.rows,
    };
    const widthsChanged = updateColumnMeasurements(data.rows, firstCol);
    if (widthsChanged) configureCanvas();
    const adjustedLogicalLeft = viewport.scrollLeft * state.colScale;
    const adjustedHorizontal = visibleColumnRange(adjustedLogicalLeft, viewport.clientWidth);
    renderHeader(firstCol, colCount, adjustedHorizontal.visibleCol, adjustedHorizontal.fractionalLeft);
    renderRows(
      data.rows,
      firstRow,
      firstCol,
      visibleRow,
      logicalTop % ROW_HEIGHT,
      adjustedHorizontal.visibleCol,
      adjustedHorizontal.fractionalLeft,
    );
    if (widthsChanged) scheduleRender();
    const lastRow = Math.min(state.file.row_count, firstRow + data.rows.length);
    elements.viewStatus.textContent = `显示第 ${(firstRow + 1).toLocaleString()}–${lastRow.toLocaleString()} 行`;
  } catch (error) {
    if (error.name === "AbortError") return;
    if (token === state.renderToken) notify(error.message, true);
  }
}

function renderHeader(firstCol, colCount, visibleCol, fractionalLeft) {
  const fragment = document.createDocumentFragment();
  const corner = document.createElement("div");
  corner.className = "row-number header-number";
  corner.style.left = `${elements.tableViewport.scrollLeft}px`;
  corner.style.width = `${ROW_NUMBER_WIDTH}px`;
  corner.textContent = "#";
  fragment.append(corner);

  for (let offset = 0; offset < colCount; offset += 1) {
    const column = firstCol + offset;
    const header = document.createElement("div");
    header.className = "column-header";
    header.style.left = `${columnPosition(column, visibleCol, fractionalLeft)}px`;
    header.style.width = `${state.columnWidths[column]}px`;
    const number = document.createElement("small");
    number.textContent = String(column + 1);
    const label = document.createElement("span");
    label.textContent = state.file.headers[column] || "未命名列";
    label.title = label.textContent;
    header.append(number, label);
    fragment.append(header);
  }
  elements.tableHeader.replaceChildren(fragment);
}

function columnPosition(column, visibleCol, fractionalLeft) {
  return elements.tableViewport.scrollLeft - fractionalLeft + ROW_NUMBER_WIDTH + state.columnOffsets[column] - state.columnOffsets[visibleCol];
}

function renderRows(rows, firstRow, firstCol, visibleRow, fractionalTop, visibleCol, fractionalLeft) {
  const fragment = document.createDocumentFragment();
  rows.forEach((rowData, rowOffset) => {
    const rowIndex = firstRow + rowOffset;
    const row = document.createElement("div");
    row.className = "table-row";
    row.style.top = `${elements.tableViewport.scrollTop - fractionalTop + HEADER_HEIGHT + (rowIndex - visibleRow) * ROW_HEIGHT}px`;
    row.style.width = `${elements.tableCanvas.clientWidth}px`;

    const rowNumber = document.createElement("div");
    rowNumber.className = "row-number";
    rowNumber.style.left = `${elements.tableViewport.scrollLeft}px`;
    rowNumber.style.width = `${ROW_NUMBER_WIDTH}px`;
    rowNumber.textContent = (rowIndex + 1).toLocaleString();
    row.append(rowNumber);

    rowData.cells.forEach((value, colOffset) => {
      const colIndex = firstCol + colOffset;
      const cell = document.createElement("button");
      cell.type = "button";
      cell.className = "table-cell";
      cell.dataset.row = String(rowIndex);
      cell.dataset.col = String(colIndex);
      if (state.selected?.row === rowIndex && state.selected?.col === colIndex) cell.classList.add("selected");
      cell.style.left = `${columnPosition(colIndex, visibleCol, fractionalLeft)}px`;
      cell.style.width = `${state.columnWidths[colIndex]}px`;
      cell.textContent = value;
      cell.title = value;
      row.append(cell);
    });
    fragment.append(row);
  });
  elements.rowsLayer.replaceChildren(fragment);
}

function updateSelectedCellHighlight() {
  const prev = elements.rowsLayer.querySelector(".table-cell.selected");
  if (prev) prev.classList.remove("selected");
  if (!state.selected) return;
  const next = elements.rowsLayer.querySelector(
    `.table-cell[data-row="${state.selected.row}"][data-col="${state.selected.col}"]`,
  );
  if (next) next.classList.add("selected");
}

async function selectCell(row, col, editAfterLoad = false) {
  if (!state.file) return;
  state.selected = { row, col };
  updateSelectedCellHighlight();
  cancelEdit();
  elements.cellAddress.textContent = `R${row + 1} · C${col + 1} · ${state.file.headers[col] || "未命名列"}`;
  elements.cellValue.value = "正在加载…";
  elements.copyButton.disabled = true;
  elements.editButton.disabled = true;
  try {
    const result = await api(`/api/files/${state.file.id}/cell/${row}/${col}`);
    if (state.selected?.row !== row || state.selected?.col !== col) return;
    elements.cellValue.value = result.value;
    state.editingOriginal = result.value;
    elements.copyButton.disabled = false;
    elements.editButton.disabled = false;
    if (editAfterLoad) beginEdit();
  } catch (error) {
    notify(error.message, true);
  }
}

function resetCellDetail() {
  state.selected = null;
  elements.cellAddress.textContent = "选择一个单元格";
  elements.cellValue.value = "";
  elements.cellValue.readOnly = true;
  elements.copyButton.disabled = true;
  elements.editButton.disabled = true;
  elements.editActions.hidden = true;
}

async function copySelectedCell() {
  if (!state.selected || elements.copyButton.disabled) return;
  try {
    await navigator.clipboard.writeText(elements.cellValue.value);
    notify("已复制到剪贴板");
  } catch {
    notify("复制失败，请手动复制", true);
  }
}

function beginEdit() {
  if (!state.selected || elements.editButton.disabled) return;
  state.editingOriginal = elements.cellValue.value;
  elements.cellValue.readOnly = false;
  elements.editActions.hidden = false;
  elements.editButton.disabled = true;
  elements.cellValue.focus();
}

function cancelEdit() {
  if (!elements.cellValue.readOnly) elements.cellValue.value = state.editingOriginal;
  elements.cellValue.readOnly = true;
  elements.editActions.hidden = true;
  elements.editButton.disabled = !state.selected;
}

async function saveEdit() {
  if (!state.file || !state.selected) return;
  const { row, col } = state.selected;
  elements.saveEditButton.disabled = true;
  try {
    await api(`/api/files/${state.file.id}/cell/${row}/${col}`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ value: elements.cellValue.value }),
    });
    state.editingOriginal = elements.cellValue.value;
    state.rowCache = null;
    cancelEdit();
    scheduleRender();
    notify("单元格已保存");
  } catch (error) {
    notify(error.message, true);
  } finally {
    elements.saveEditButton.disabled = false;
  }
}

async function search(event) {
  event.preventDefault();
  if (!state.file) return;
  const query = elements.searchInput.value.trim();
  if (!query) return;
  elements.searchButton.disabled = true;
  elements.searchResults.innerHTML = '<p class="placeholder">正在搜索…</p>';
  elements.searchCount.textContent = "";
  try {
    const results = await api(`/api/files/${state.file.id}/search`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        query,
        column: elements.searchColumn.value === "" ? null : Number(elements.searchColumn.value),
        case_sensitive: elements.caseSensitive.checked,
        max_results: 500,
      }),
    });
    renderSearchResults(results);
  } catch (error) {
    elements.searchResults.innerHTML = '<p class="placeholder">搜索失败</p>';
    notify(error.message, true);
  } finally {
    elements.searchButton.disabled = false;
  }
}

function renderSearchResults(results) {
  elements.searchCount.textContent = `${results.length} 条`;
  if (!results.length) {
    elements.searchResults.innerHTML = '<p class="placeholder">没有找到匹配内容</p>';
    return;
  }
  const fragment = document.createDocumentFragment();
  results.forEach((result) => {
    const match = result.matches[0];
    const button = document.createElement("button");
    button.type = "button";
    button.className = "search-result";
    const title = document.createElement("strong");
    title.textContent = `第 ${(result.row_index + 1).toLocaleString()} 行 · ${match?.col_name || "匹配项"}`;
    const preview = document.createElement("span");
    preview.textContent = match?.cell_text || "";
    button.append(title, preview);
    button.addEventListener("click", () => {
      jumpToCell(result.row_index, match?.col_index ?? 0);
      if (match) selectCell(result.row_index, match.col_index);
    });
    fragment.append(button);
  });
  elements.searchResults.replaceChildren(fragment);
}

function jumpToCell(row, col = 0) {
  if (!state.file) return;
  configureCanvas();
  const logicalTop = row * ROW_HEIGHT;
  elements.tableViewport.scrollTop = logicalTop / state.rowScale;
  if (col >= 0 && col < state.file.column_count) {
    const logicalLeft = Math.max(0, state.columnOffsets[col] - 80);
    elements.tableViewport.scrollLeft = logicalLeft / state.colScale;
  }
  scheduleRender();
}

function openExport() {
  if (!state.file) return;
  elements.exportStart.value = "1";
  elements.exportEnd.value = String(state.file.row_count);
  elements.exportColumns.value = "";
  elements.exportDialog.showModal();
}

async function exportData(event) {
  event.preventDefault();
  if (!state.file) return;
  const start = Number(elements.exportStart.value);
  const end = Number(elements.exportEnd.value);
  if (!Number.isInteger(start) || !Number.isInteger(end) || start < 1 || end < start || end > state.file.row_count) {
    notify("请输入有效的行范围", true);
    return;
  }
  let columns;
  const rawColumns = elements.exportColumns.value.trim();
  if (!rawColumns) {
    columns = Array.from({ length: state.file.column_count }, (_, index) => index);
  } else {
    columns = [...new Set(rawColumns.split(",").map((value) => Number(value.trim()) - 1))];
    if (columns.some((column) => !Number.isInteger(column) || column < 0 || column >= state.file.column_count)) {
      notify("列序号无效", true);
      return;
    }
  }
  setBusy(true, "正在生成导出文件…");
  try {
    const result = await api(`/api/files/${state.file.id}/export`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ columns, start_row: start - 1, end_row: end - 1 }),
    });
    elements.exportDialog.close();
    const link = document.createElement("a");
    link.href = result.download_url;
    link.download = "";
    document.body.append(link);
    link.click();
    link.remove();
    notify("导出文件已生成");
  } catch (error) {
    notify(error.message, true);
  } finally {
    setBusy(false);
  }
}

elements.openButton.addEventListener("click", () => elements.fileInput.click());
elements.emptyOpenButton.addEventListener("click", () => elements.fileInput.click());
elements.dropZone.addEventListener("click", (event) => {
  if (event.target === elements.dropZone) elements.fileInput.click();
});
elements.dropZone.addEventListener("keydown", (event) => {
  if (event.key === "Enter" || event.key === " ") elements.fileInput.click();
});
elements.fileInput.addEventListener("change", () => uploadFile(elements.fileInput.files[0]));
["dragenter", "dragover"].forEach((name) => elements.dropZone.addEventListener(name, (event) => {
  event.preventDefault();
  elements.dropZone.classList.add("dragging");
}));
["dragleave", "drop"].forEach((name) => elements.dropZone.addEventListener(name, (event) => {
  event.preventDefault();
  elements.dropZone.classList.remove("dragging");
}));
elements.dropZone.addEventListener("drop", (event) => uploadFile(event.dataTransfer.files[0]));
elements.tableViewport.addEventListener("scroll", scheduleRender, { passive: true });
elements.rowsLayer.addEventListener("click", (event) => {
  const cell = event.target.closest(".table-cell");
  if (!cell) return;
  selectCell(Number(cell.dataset.row), Number(cell.dataset.col));
});
elements.rowsLayer.addEventListener("dblclick", (event) => {
  const cell = event.target.closest(".table-cell");
  if (!cell) return;
  selectCell(Number(cell.dataset.row), Number(cell.dataset.col), true);
});
window.addEventListener("dragover", (event) => {
  if (event.dataTransfer?.types?.includes("Files")) event.preventDefault();
});
window.addEventListener("drop", (event) => {
  if (!event.dataTransfer?.files?.length) return;
  event.preventDefault();
  if (event.target.closest("#dropZone")) return;
  uploadFile(event.dataTransfer.files[0]);
});
window.addEventListener("keydown", (event) => {
  if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "f" && state.file) {
    event.preventDefault();
    elements.searchInput.focus();
    elements.searchInput.select();
  } else if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "s" && !elements.cellValue.readOnly) {
    event.preventDefault();
    saveEdit();
  } else if (event.key === "Escape" && !elements.cellValue.readOnly) {
    cancelEdit();
  }
});
window.addEventListener("resize", () => {
  state.columnLayoutDirty = true;
  scheduleRender();
});
elements.searchForm.addEventListener("submit", search);
elements.copyButton.addEventListener("click", copySelectedCell);
elements.editButton.addEventListener("click", beginEdit);
elements.cancelEditButton.addEventListener("click", cancelEdit);
elements.saveEditButton.addEventListener("click", saveEdit);
elements.exportButton.addEventListener("click", openExport);
elements.exportForm.addEventListener("submit", exportData);
elements.closeExportButton.addEventListener("click", () => elements.exportDialog.close());
elements.cancelExportButton.addEventListener("click", () => elements.exportDialog.close());
