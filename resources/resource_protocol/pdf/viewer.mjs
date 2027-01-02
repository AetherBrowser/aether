/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

// The PDF viewer: Servo loads this module in PDF documents (`dom_pdf_viewer_module`).

const PDFJS = "resource:///pdfjs/";
const PX_PER_PT = 96 / 72;
const ZOOM_STEPS = [0.5, 0.75, 1, 1.25, 1.5, 2, 3, 4];
const MAX_ZOOM = ZOOM_STEPS.at(-1);
const THUMBNAIL_WIDTH = 120;
const THUMBNAIL_MARGIN = 16;
const PAGE_MARGIN = 24;
const MIN_SCROLL_THUMB_HEIGHT = 32;
// The wheel distance of one zoom step, in CSS pixels. A touchpad sends it in many small events.
const WHEEL_ZOOM_DISTANCE = 50;
// Limits of one canvas, like the viewer of Firefox. A larger page is drawn at a lower resolution.
const MAX_CANVAS_PIXELS = 2 ** 25;
const MAX_CANVAS_SIDE = 32767;
// Limits of the pages that stay rendered, unless they are all in view.
const MAX_RENDERED_PAGES = 10;
const MAX_RENDERED_PIXELS = 2 ** 26;
const CONTENT_SECURITY_POLICY = [
  "default-src 'none'",
  "script-src resource: 'wasm-unsafe-eval'",
  "worker-src data: resource:",
  "connect-src resource:",
  "img-src resource: blob: data:",
  "style-src resource: 'unsafe-inline'",
  "font-src blob: data:",
  "base-uri 'none'",
  "form-action 'none'",
].join("; ");

function icon(name) {
  return `<img class="icon" src="resource:///icons/${name}.svg" alt="" draggable="false" />`;
}

const TEMPLATE = `
  <header id="toolbar">
    <span class="group">
      <button id="sidebar-toggle" title="Thumbnails" aria-pressed="false" disabled>${icon("sidebar")}</button>
      <button id="previous" title="Previous page" disabled>${icon("page-up")}</button>
      <span class="separator"></span>
      <button id="next" title="Next page" disabled>${icon("page-down")}</button>
      <input id="page-number" type="number" min="1" value="1" aria-label="Page" disabled />
      <span id="page-count"></span>
    </span>
    <span class="group">
      <button id="zoom-out" title="Zoom out" disabled>${icon("zoom-out")}</button>
      <span class="separator"></span>
      <button id="zoom-in" title="Zoom in" disabled>${icon("zoom-in")}</button>
      <select id="zoom" aria-label="Zoom" disabled>
        <option value="page-width">Page width</option>
        <option value="page-fit">Page fit</option>
        ${ZOOM_STEPS.map(step => `<option value="${step}">${step * 100}%</option>`).join("")}
      </select>
    </span>
  </header>
  <div id="content">
    <nav id="sidebar" aria-label="Thumbnails" hidden></nav>
    <main id="pages" tabindex="-1"><p id="status">Loading…</p></main>
    <div id="scrollbar" aria-hidden="true"><div id="scroll-thumb" hidden></div></div>
  </div>
`;

function loadStylesheet(path) {
  const link = document.createElement("link");
  link.rel = "stylesheet";
  link.href = `resource:///${path}`;
  document.head.append(link);
  return new Promise(resolve => {
    link.onload = link.onerror = resolve;
  });
}

// This document has an opaque origin: a worker can only start from a data: URL, which imports
// the worker of pdf.js. A blob: URL would be blocked as mixed content in frames of secure pages.
function startWorker() {
  const source = `import ${JSON.stringify(`${PDFJS}build/pdf.worker.min.mjs`)};`;
  return new Worker(`data:text/javascript,${encodeURIComponent(source)}`, { type: "module" });
}

function fileName() {
  const name = location.pathname.split("/").pop();
  try {
    return decodeURIComponent(name) || location.hostname;
  } catch {
    return name;
  }
}

function restrictPage() {
  const meta = document.createElement("meta");
  meta.httpEquiv = "Content-Security-Policy";
  meta.content = CONTENT_SECURITY_POLICY;
  document.head.append(meta);
}

// pdf.js, its worker and the style sheets load in parallel. The toolbar waits for its style.
restrictPage();
document.title = fileName();
const worker = startWorker();
const stylesheets = Promise.all(["style/page.css", "pdf/viewer.css"].map(loadStylesheet));
const pdfjsModule = import(`${PDFJS}build/pdf.min.mjs`);

const view = document.createElement("div");
view.innerHTML = TEMPLATE;
const pagesElement = view.querySelector("#pages");
const scrollbar = view.querySelector("#scrollbar");
const scrollThumb = view.querySelector("#scroll-thumb");
const sidebar = view.querySelector("#sidebar");
const sidebarToggle = view.querySelector("#sidebar-toggle");
const pageNumber = view.querySelector("#page-number");
const pageCount = view.querySelector("#page-count");
const zoomSelect = view.querySelector("#zoom");
const previousButton = view.querySelector("#previous");
const nextButton = view.querySelector("#next");
const zoomOutButton = view.querySelector("#zoom-out");
const zoomInButton = view.querySelector("#zoom-in");

let pdfjs;
let pdf;
let zoom = "page-fit";
let scale = 1;
let current = 0;
// The page asked for last, which stays the current one until the view moves.
let target = null;
let rendering = false;
// The wheel distance since the last zoom step.
let wheelDistance = 0;
// The page being drawn: its drawing stops once it leaves the view or the resolution changes.
let drawing = null;
const pageSizes = new Map();
const slots = [];
const thumbnails = [];
const renderedSlots = [];
// Draws every thumbnail, which is then an image: in Servo, a canvas takes far more memory.
const thumbnailCanvas = document.createElement("canvas");

function showStatus(message) {
  const status = document.createElement("p");
  status.id = "status";
  status.textContent = message;
  pagesElement.replaceChildren(status);
}

function pageSize(index) {
  return pageSizes.get(index) || pageSizes.get(0);
}

function computeScale() {
  if (zoom !== "page-width" && zoom !== "page-fit") {
    return Number(zoom) * PX_PER_PT;
  }
  const [width, height] = pageSize(0);
  const widthScale = (pagesElement.clientWidth - 2 * PAGE_MARGIN) / width;
  const maxScale = MAX_ZOOM * PX_PER_PT;
  if (zoom === "page-width") {
    return Math.min(widthScale, maxScale);
  }
  return Math.min(widthScale, (pagesElement.clientHeight - 2 * PAGE_MARGIN) / height, maxScale);
}

// Canvas pixels per point of the PDF, before the limits of a canvas.
function resolution() {
  return scale * devicePixelRatio;
}

function canvasViewport(page, viewport) {
  const output = new pdfjs.OutputScale();
  output.limitCanvas(viewport.width, viewport.height, MAX_CANVAS_PIXELS, MAX_CANVAS_SIDE);
  return page.getViewport({ scale: viewport.scale * output.sx });
}

function sizeSlot(slot) {
  const [width, height] = pageSize(slot.index);
  slot.element.style.width = `${Math.floor(width * scale)}px`;
  slot.element.style.height = `${Math.floor(height * scale)}px`;
}

function pageTop(slot) {
  return slot.element.offsetTop - pagesElement.offsetTop;
}

// The size of a page is only known once it is rendered. What follows it must not move in the view.
function setPageSize(slot, viewport) {
  const height = slot.element.offsetHeight;
  const startsAboveView = pageTop(slot) < pagesElement.scrollTop;
  pageSizes.set(slot.index, [viewport.width / viewport.scale, viewport.height / viewport.scale]);
  sizeSlot(slot);
  if (startsAboveView) {
    pagesElement.scrollTop += slot.element.offsetHeight - height;
  }
  updateScrollbar();
}

// Servo has no scroll bars, so the viewer draws its own.
function updateScrollbar() {
  const { scrollTop, clientHeight, scrollHeight } = pagesElement;
  const track = scrollbar.clientHeight;
  const height = Math.max((track * clientHeight) / scrollHeight, MIN_SCROLL_THUMB_HEIGHT);
  const top = (scrollTop / (scrollHeight - clientHeight)) * (track - height);
  scrollThumb.hidden = scrollHeight <= clientHeight;
  scrollThumb.style.height = `${height}px`;
  scrollThumb.style.transform = `translateY(${top || 0}px)`;
}

// A press beside the thumb brings its middle under the pointer, then drags it too.
function dragScrollThumb(event) {
  if (event.button !== 0 || scrollThumb.hidden) {
    return;
  }
  event.preventDefault();
  const track = scrollbar.getBoundingClientRect();
  const thumb = scrollThumb.getBoundingClientRect();
  const onThumb = event.clientY >= thumb.top && event.clientY < thumb.bottom;
  const grip = onThumb ? event.clientY - thumb.top : thumb.height / 2;
  const move = ({ clientY, buttons }) => {
    if (!(buttons & 1)) {
      stop();
      return;
    }
    const { clientHeight, scrollHeight } = pagesElement;
    const position = (clientY - grip - track.top) / (track.height - thumb.height);
    pagesElement.scrollTop = position * (scrollHeight - clientHeight);
  };
  const stop = () => {
    window.removeEventListener("mousemove", move);
    window.removeEventListener("mouseup", stop);
  };
  window.addEventListener("mousemove", move);
  window.addEventListener("mouseup", stop);
  if (!onThumb) {
    move(event);
  }
}

// Keeps the top of the view at the same place of its page when the scale changes. Above a page,
// the distance to the page is kept, since the margins do not scale.
function layout() {
  const [anchor] = visibleItems(pagesElement, slots);
  const height = anchor?.element.offsetHeight;
  const offset = anchor && pagesElement.scrollTop - pageTop(anchor);
  scale = computeScale();
  zoomOutButton.disabled = !nextZoomStep(-1);
  zoomInButton.disabled = !nextZoomStep(1);
  for (const slot of slots) {
    sizeSlot(slot);
  }
  if (anchor) {
    const newOffset = offset > 0 ? (offset * anchor.element.offsetHeight) / height : offset;
    pagesElement.scrollTop = pageTop(anchor) + newOffset;
  }
  update();
}

// The items shown in the container. They follow each other from top to bottom, so a binary search
// finds the first one, with as few layout queries as possible.
function visibleItems(container, items) {
  const top = container.scrollTop + container.offsetTop;
  const bottom = top + container.clientHeight;
  let first = 0;
  let end = items.length;
  while (first < end) {
    const middle = (first + end) >> 1;
    const { offsetTop, offsetHeight } = items[middle].element;
    if (offsetTop + offsetHeight > top + 1) {
      end = middle;
    } else {
      first = middle + 1;
    }
  }
  let last = first;
  while (last < items.length && items[last].element.offsetTop < bottom - 1) {
    last++;
  }
  return items.slice(first, last);
}

// The page asked for while the view has not moved since. Otherwise the first visible page, or the
// last one at the end of the document, where no page can follow.
function currentIndex(visible) {
  const { scrollTop, clientHeight, scrollHeight } = pagesElement;
  if (target?.scrollTop === scrollTop) {
    return target.index;
  }
  if (!visible.length) {
    return 0;
  }
  const atEnd = scrollTop > 0 && scrollTop + clientHeight >= scrollHeight - 1;
  return (atEnd ? visible.at(-1) : visible[0]).index;
}

function evictRenderedSlots() {
  const visible = visibleItems(pagesElement, slots);
  let pixels = 0;
  for (const { canvas } of renderedSlots) {
    pixels += canvas.width * canvas.height;
  }
  while (renderedSlots.length > MAX_RENDERED_PAGES || pixels > MAX_RENDERED_PIXELS) {
    const position = renderedSlots.findIndex(slot => !visible.includes(slot));
    if (position < 0) {
      return;
    }
    const [slot] = renderedSlots.splice(position, 1);
    pixels -= slot.canvas.width * slot.canvas.height;
    releaseCanvas(slot);
    slot.canvas = null;
    slot.element.replaceChildren();
    slot.resolution = null;
    pdf.getPage(slot.index + 1).then(page => page.cleanup());
  }
}

// Frees the memory of the canvas now, rather than at the next garbage collection.
function releaseCanvas(slot) {
  if (slot.canvas) {
    slot.canvas.width = 0;
    slot.canvas.height = 0;
  }
}

async function renderPage(slot) {
  const renderScale = scale;
  slot.resolution = resolution();
  const page = await pdf.getPage(slot.index + 1);
  const viewport = page.getViewport({ scale: renderScale });
  setPageSize(slot, viewport);

  // A new canvas, so that the page keeps showing its previous rendering until this one is done.
  const canvas = document.createElement("canvas");
  const outputViewport = canvasViewport(page, viewport);
  canvas.width = Math.floor(outputViewport.width);
  canvas.height = Math.floor(outputViewport.height);
  const task = page.render({ canvas, viewport: outputViewport });
  drawing = { slot, task };
  try {
    await task.promise;
  } catch (error) {
    canvas.width = 0;
    if (error instanceof pdfjs.RenderingCancelledException) {
      slot.resolution = null;
      return;
    }
    throw error;
  } finally {
    drawing = null;
  }

  const textLayer = document.createElement("div");
  textLayer.className = "textLayer";
  releaseCanvas(slot);
  slot.canvas = canvas;
  slot.element.style.setProperty("--scale-factor", renderScale);
  slot.element.replaceChildren(canvas, textLayer);
  const position = renderedSlots.indexOf(slot);
  if (position >= 0) {
    renderedSlots.splice(position, 1);
  }
  renderedSlots.push(slot);

  await new pdfjs.TextLayer({
    textContentSource: page.streamTextContent(),
    container: textLayer,
    viewport,
  }).render();
  slot.element.append(...(await createLinks(page, viewport)));
}

async function createLinks(page, viewport) {
  const links = [];
  for (const { subtype, url, dest, rect } of await page.getAnnotations()) {
    if (subtype !== "Link" || !(url || dest)) {
      continue;
    }
    const link = document.createElement("a");
    link.className = "link";
    if (url) {
      link.href = url;
      link.title = url;
      link.target = "_top";
      link.rel = "noopener noreferrer nofollow";
    } else {
      link.href = "#";
      link.addEventListener("click", event => {
        event.preventDefault();
        goToDestination(dest).catch(error => console.error(error));
      });
    }
    const [x1, y1] = viewport.convertToViewportPoint(rect[0], rect[1]);
    const [x2, y2] = viewport.convertToViewportPoint(rect[2], rect[3]);
    link.style.left = `${(100 * Math.min(x1, x2)) / viewport.width}%`;
    link.style.top = `${(100 * Math.min(y1, y2)) / viewport.height}%`;
    link.style.width = `${(100 * Math.abs(x2 - x1)) / viewport.width}%`;
    link.style.height = `${(100 * Math.abs(y2 - y1)) / viewport.height}%`;
    links.push(link);
  }
  return links;
}

async function goToDestination(dest) {
  const destination = typeof dest === "string" ? await pdf.getDestination(dest) : dest;
  if (!Array.isArray(destination)) {
    return;
  }
  const [page, kind, , top] = destination;
  const number = typeof page === "object" ? (await pdf.getPageIndex(page)) + 1 : page + 1;
  let offset = 0;
  if (kind?.name === "XYZ" && typeof top === "number") {
    const viewport = (await pdf.getPage(number)).getViewport({ scale });
    offset = viewport.convertToViewportPoint(0, top)[1];
  }
  goToPage(number, offset);
}

async function renderThumbnail(thumbnail) {
  thumbnail.ratio = devicePixelRatio;
  const page = await pdf.getPage(thumbnail.index + 1);
  const { width } = page.getViewport({ scale: 1 });
  const viewport = page.getViewport({ scale: THUMBNAIL_WIDTH / width });
  const outputViewport = canvasViewport(page, viewport);
  thumbnailCanvas.width = Math.floor(outputViewport.width);
  thumbnailCanvas.height = Math.floor(outputViewport.height);
  await page.render({ canvas: thumbnailCanvas, viewport: outputViewport }).promise;
  thumbnail.image.style.height = `${Math.floor(viewport.height)}px`;
  thumbnail.image.src = thumbnailCanvas.toDataURL();
}

// Renders the visible pages, then the visible thumbnails, one at a time. What is visible is looked
// up again before each one, so a page that the view has left is not rendered.
async function render() {
  if (rendering) {
    return;
  }
  rendering = true;
  for (;;) {
    const slot = visibleItems(pagesElement, slots).find(item => item.resolution !== resolution());
    const thumbnail = sidebar.hidden
      ? undefined
      : visibleItems(sidebar, thumbnails).find(item => item.ratio !== devicePixelRatio);
    if (!slot && !thumbnail) {
      break;
    }
    const rendered = slot ? renderPage(slot) : renderThumbnail(thumbnail);
    await rendered.catch(error => console.error(error));
    evictRenderedSlots();
  }
  rendering = false;
}

function update() {
  const visible = visibleItems(pagesElement, slots);
  if (drawing && (drawing.slot.resolution !== resolution() || !visible.includes(drawing.slot))) {
    drawing.task.cancel();
  }
  const previous = current;
  current = currentIndex(visible);
  if (current !== previous) {
    thumbnails[previous]?.element.classList.remove("current");
    showCurrentThumbnail();
  }
  pageNumber.value = current + 1;
  previousButton.disabled = current === 0;
  nextButton.disabled = current === slots.length - 1;
  updateScrollbar();
  render();
}

function showCurrentThumbnail() {
  const element = thumbnails[current]?.element;
  if (!element) {
    return;
  }
  element.classList.add("current");
  const top = element.offsetTop - sidebar.offsetTop;
  const bottom = top + element.offsetHeight;
  if (top < sidebar.scrollTop || bottom > sidebar.scrollTop + sidebar.clientHeight) {
    sidebar.scrollTop = top - THUMBNAIL_MARGIN;
  }
}

// The offset is the distance from the top of the page, in CSS pixels.
function goToPage(number, offset = 0) {
  const index = Math.min(Math.max(Math.trunc(number), 1), slots.length) - 1;
  pagesElement.scrollTop = pageTop(slots[index]) + offset - PAGE_MARGIN;
  target = { index, scrollTop: pagesElement.scrollTop };
  update();
}

// The view of a URL such as `document.pdf#page=3&zoom=150`.
function goToUrlView() {
  const view = new URLSearchParams(location.hash.slice(1));
  const urlZoom = view.get("zoom");
  const value = urlZoom > 0 ? String(urlZoom / 100) : urlZoom;
  if (Array.from(zoomSelect.options).some(option => option.value === value)) {
    setZoom(value);
  }
  const number = Number(view.get("page"));
  if (number > 0) {
    goToPage(number);
  }
}

// Servo unloads the PDF when the tab leaves it. The URL keeps the view for the way back.
function saveView() {
  if (current > 0 || zoom !== "page-width" || document.URL.includes("#")) {
    const urlZoom = zoom > 0 ? zoom * 100 : zoom;
    history.replaceState(null, "", `#page=${current + 1}&zoom=${urlZoom}`);
  }
}

function setZoom(value) {
  zoom = value;
  zoomSelect.value = value;
  layout();
}

function nextZoomStep(direction) {
  const level = scale / PX_PER_PT;
  return direction > 0
    ? ZOOM_STEPS.find(step => step > level + 0.01)
    : ZOOM_STEPS.findLast(step => step < level - 0.01);
}

function stepZoom(direction) {
  const next = nextZoomStep(direction);
  if (next) {
    setZoom(String(next));
  }
}

// The shortcuts of the browser zoom the PDF instead of the whole viewer.
function zoomWithKeyboard(event) {
  if (!(event.ctrlKey || event.metaKey) || event.altKey) {
    return;
  }
  if (event.key === "+" || event.key === "=") {
    event.preventDefault();
    stepZoom(1);
  } else if (event.key === "-" || event.key === "_") {
    event.preventDefault();
    stepZoom(-1);
  } else if (event.key === "0" || event.code === "Digit0") {
    // Not prevented, so that the browser resets its own zoom too.
    setZoom("page-width");
  }
}

function zoomWithWheel(event) {
  if (!event.ctrlKey) {
    return;
  }
  event.preventDefault();
  wheelDistance += event.deltaY;
  if (Math.abs(wheelDistance) >= WHEEL_ZOOM_DISTANCE) {
    stepZoom(-Math.sign(wheelDistance));
    wheelDistance = 0;
  }
}

// An empty or invalid number gives way to the current page.
function goToTypedPage() {
  const number = Number(pageNumber.value);
  if (number) {
    goToPage(number);
  } else {
    pageNumber.value = current + 1;
  }
}

function buildPages() {
  for (let index = 0; index < pdf.numPages; index++) {
    const element = document.createElement("div");
    element.className = "page";
    slots.push({ index, element, canvas: null, resolution: null });
  }
  pagesElement.replaceChildren(...slots.map(slot => slot.element));
  pageCount.textContent = `of ${pdf.numPages}`;
  pageNumber.max = pdf.numPages;
}

// Built when the sidebar opens for the first time, since it may never open.
function buildThumbnails() {
  for (const { index } of slots) {
    const element = document.createElement("a");
    element.className = "thumbnail";
    element.href = `#page=${index + 1}`;
    const image = document.createElement("img");
    image.alt = "";
    const [width, height] = pageSize(index);
    image.style.height = `${Math.floor((THUMBNAIL_WIDTH * height) / width)}px`;
    element.append(image, String(index + 1));
    element.addEventListener("click", event => {
      event.preventDefault();
      goToPage(index + 1);
    });
    thumbnails.push({ index, element, image, ratio: null });
  }
  sidebar.replaceChildren(...thumbnails.map(thumbnail => thumbnail.element));
}

function bindToolbar() {
  for (const control of document.querySelectorAll("#toolbar [disabled]")) {
    control.disabled = false;
  }
  previousButton.addEventListener("click", () => goToPage(current));
  nextButton.addEventListener("click", () => goToPage(current + 2));
  pageNumber.addEventListener("change", goToTypedPage);
  pageNumber.addEventListener("keydown", event => {
    if (event.key === "Enter") {
      goToTypedPage();
      pagesElement.focus();
    }
  });
  zoomSelect.addEventListener("change", () => setZoom(zoomSelect.value));
  zoomInButton.addEventListener("click", () => stepZoom(1));
  zoomOutButton.addEventListener("click", () => stepZoom(-1));
  sidebarToggle.addEventListener("click", () => {
    if (!thumbnails.length) {
      buildThumbnails();
    }
    sidebar.hidden = !sidebar.hidden;
    sidebarToggle.setAttribute("aria-pressed", String(!sidebar.hidden));
    showCurrentThumbnail();
    layout();
  });
  pagesElement.addEventListener("scroll", update);
  scrollbar.addEventListener("mousedown", dragScrollThumb);
  scrollbar.addEventListener("wheel", event => {
    if (!event.ctrlKey) {
      pagesElement.scrollTop += event.deltaY;
    }
  });
  window.addEventListener("keydown", zoomWithKeyboard);
  window.addEventListener("wheel", zoomWithWheel, { passive: false });
  sidebar.addEventListener("scroll", render);
  window.addEventListener("resize", layout);
  window.addEventListener("hashchange", goToUrlView);
  window.addEventListener("pagehide", saveView);
}

async function openPdf(data) {
  pdfjs = await pdfjsModule;
  pdfjs.GlobalWorkerOptions.workerPort = worker;
  const loadingTask = pdfjs.getDocument({
    data: new Uint8Array(data),
    cMapUrl: `${PDFJS}cmaps/`,
    standardFontDataUrl: `${PDFJS}standard_fonts/`,
    wasmUrl: `${PDFJS}wasm/`,
    iccUrl: `${PDFJS}iccs/`,
  });
  const failure = new Promise((_, reject) => {
    loadingTask.onPassword = () => reject(new pdfjs.PasswordException("Password required"));
    worker.addEventListener("error", () => reject(new Error("The worker of pdf.js failed")));
  });
  pdf = await Promise.race([loadingTask.promise, failure]);
  const { width, height } = (await pdf.getPage(1)).getViewport({ scale: 1 });
  pageSizes.set(0, [width, height]);
}

async function showTitle() {
  const { info } = await pdf.getMetadata();
  const title = typeof info?.Title === "string" ? info.Title.trim() : "";
  if (title) {
    document.title = title;
  }
}

async function main() {
  await stylesheets;
  document.body.replaceChildren(...view.children);

  let data;
  try {
    data = await window.pdfData;
  } catch (error) {
    console.error(error);
    showStatus("This PDF could not be loaded.");
    return;
  }
  try {
    await openPdf(data);
  } catch (error) {
    console.error(error);
    showStatus(
      error.name === "PasswordException"
        ? "This PDF is protected by a password."
        : "This PDF could not be displayed.",
    );
    worker.terminate();
    return;
  }

  buildPages();
  bindToolbar();
  layout();
  goToUrlView();
  if (window.top === window) {
    pagesElement.focus();
  }
  await showTitle();
}

main().catch(error => console.error(error));
