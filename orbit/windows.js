/** One desktop controller per active workspace. Only plain geometry is saved. */
function mountWindows(root, {item, save, mount, onActive}) {
  const dock = root.querySelector(".dock");
  const buttons = new Map([...dock.children].map(b => [b.title, b]));
  const stage = document.createElement("div");
  stage.className = "window-stage";
  root.append(stage);
  const views = new Map();
  const stack = [];
  const top = () => stack.findLast(w => !w.minimized);
  const narrow = () => stage.clientWidth < 720;

  // Clamp displayed geometry without overwriting the wide-screen arrangement.
  function bounds({x, y, width, height}) {
    const W = stage.clientWidth, H = stage.clientHeight;
    width = Math.min(W, Math.max(340, width));
    height = Math.min(H, Math.max(220, height));
    return {
      x: Math.min(W - width, Math.max(0, x)),
      y: Math.min(H - height, Math.max(0, y)),
      width, height
    };
  }

  function layout() {
    const front = top();
    stack.forEach((w, i) => {
      const {panel, zoom, move, grip} = views.get(w.tool);
      const full = narrow() || w.maximized;
      const rect = full
        ? {x: 0, y: 0, width: stage.clientWidth, height: stage.clientHeight}
        : bounds(w);
      Object.assign(panel.style, {
        left: rect.x + "px", top: rect.y + "px", width: rect.width + "px",
        height: rect.height + "px", zIndex: i + 1,
      });
      panel.hidden = w.minimized || (narrow() && front !== w);
      panel.dataset.front = String(front === w);
      grip.hidden = move.hidden = full;
      zoom.hidden = narrow();
      zoom.ariaLabel = zoom.title = w.maximized ? "Restore" : "Maximize";
      zoom.textContent = w.maximized ? "❐" : "□";
    });
    for (const [tool, button] of buttons) {
      button.setAttribute("aria-pressed", front?.tool === tool);
      button.classList.toggle("running", views.has(tool));
    }
    root.querySelector(".clock").hidden = !!front;
    root.querySelector(".bar span").textContent = "Orbit　 " + (front?.tool || "Desktop");
  }

  function commit() {
    item.layout = {windows: stack.map(w => ({...w}))};
    layout();
    save();
    onActive(top()?.tool || "");
  }

  function raise(w) {
    if (top() === w) return;
    stack.splice(stack.indexOf(w), 1);
    stack.push(w);
    w.minimized = false;
    commit();
  }

  function refocus(fallback) {
    const view = views.get(top()?.tool);
    if (!view) return buttons.get(fallback)?.focus();
    const target = view.last?.isConnected ? view.last : view.panel.querySelector("textarea") || view.panel.querySelector("input");
    target?.focus();
    // Browsers may reveal only the caret when an editor receives focus.
    if (target?.matches("textarea")) target.scrollIntoView({block: "nearest", inline: "nearest"});
    if (!view.panel.contains(document.activeElement)) view.panel.focus();
  }

  function dismiss(w, minimize = false) {
    if (!w) return;
    if (minimize) w.minimized = true;
    else {
      const view = views.get(w.tool);
      view.cleanup?.();
      view.panel.remove();
      views.delete(w.tool);
      stack.splice(stack.indexOf(w), 1);
    }
    commit();
    refocus(w.tool);
  }

  function attach(w) {
    const panel = document.createElement("div");
    panel.className = "panel window";
    panel.id = "window-" + item.id + "-" + w.tool.toLowerCase();
    panel.dataset.tool = w.tool;
    panel.tabIndex = -1;
    panel.setAttribute("role", "region");
    panel.setAttribute("aria-label", w.tool);
    panel.innerHTML = `
      <div class="window-title">
        <h2></h2>
        <button class="move" aria-label="Move" title="Move with arrows, resize with Shift + arrows">✥</button>
        <button aria-label="Minimize" title="Minimize">−</button>
        <button></button>
        <button class="close" aria-label="Close" title="Close">×</button>
      </div>
      <div class="tool-content"></div>`;
    const title = panel.firstElementChild;
    title.firstElementChild.textContent = w.tool;
    const [move, minimize, zoom, close] = title.querySelectorAll("button");
    const grip = document.createElement("span");
    grip.className = "resize-grip";
    grip.title = "Resize";
    const view = {panel, move, zoom, grip};
    views.set(w.tool, view);
    stack.push(w);
    view.cleanup = mount(w.tool, panel.lastElementChild);
    panel.append(grip);
    stage.append(panel);
    panel.onpointerdown = () => raise(w);
    panel.onfocusin = event => {
      if (panel !== event.target && !title.contains(event.target)) view.last = event.target;
      raise(w);
    };
    close.onclick = () => dismiss(w);
    minimize.onclick = () => dismiss(w, true);
    zoom.onclick = () => {
      w.maximized = !w.maximized;
      commit();
    };
    move.onkeydown = event => {
      const delta = {ArrowLeft: [-24, 0], ArrowRight: [24, 0], ArrowUp: [0, -24], ArrowDown: [0, 24]}[event.key];
      if (!delta || event.ctrlKey || event.altKey || event.metaKey) return;
      event.preventDefault();
      const rect = bounds(w);
      rect[event.shiftKey ? "width" : "x"] += delta[0];
      rect[event.shiftKey ? "height" : "y"] += delta[1];
      Object.assign(w, bounds(rect));
      commit();
    };
    move.onclick = () => {
      const tips = panel.querySelector(".move-help");
      if (tips) return tips.remove();
      const help = document.createElement("span");
      help.className = "move-help";
      help.setAttribute("role", "status");
      help.textContent = "Arrows move · Shift + arrows resize";
      move.append(help);
    };
    move.onblur = () => move.querySelector(".move-help")?.remove();
    function enableDrag(handle, resize) {
      handle.onpointerdown = event => {
        if (event.target.closest("button") || event.button || w.maximized || narrow()) return;
        event.preventDefault();
        if (!panel.contains(document.activeElement)) panel.focus();
        handle.setPointerCapture(event.pointerId);
        const start = bounds(w);
        handle.onpointermove = next => {
          const rect = {...start};
          rect[resize ? "width" : "x"] += next.clientX - event.clientX;
          rect[resize ? "height" : "y"] += next.clientY - event.clientY;
          Object.assign(w, bounds(rect));
          layout();
        };
        handle.onlostpointercapture = () => {
          handle.onpointermove = null;
          commit();
        };
      };
    }
    enableDrag(title, false);
    enableDrag(grip, true);
  }

  function open(tool) {
    if (views.has(tool)) raise(stack.find(w => w.tool === tool));
    else {
      const n = stack.length;
      const desktopWidth = narrow() ? 1000 : stage.clientWidth;
      const width = Math.min(520, desktopWidth / 2 - 12);
      const height = Math.min(510, Math.max(320, stage.clientHeight - 52));
      attach({tool, width, height, minimized: false, maximized: false,
        x: desktopWidth / 2 + (n % 2 ? 8 : -width - 8) + Math.floor(n / 2) * 24,
        y: Math.max(0, (stage.clientHeight - height) / 2) + Math.floor(n / 2) * 20,
      });
      commit();
    }
    refocus(tool);
  }

  if (Array.isArray(item.layout?.windows)) {
    for (const w of item.layout.windows) {
      if (!buttons.has(w?.tool) || views.has(w.tool)) continue;
      const {tool, x, y, width, height, minimized, maximized} = w;
      if ([x,y,width,height].every(Number.isFinite)) {
        attach({tool, x, y, width, height, minimized: !!minimized, maximized: !!maximized});
      }
    }
  }
  for (const [tool, button] of buttons) button.onclick = () => open(tool);
  const observer = new ResizeObserver(layout);
  observer.observe(stage);
  layout();
  return {
    active: top()?.tool || "",
    open,
    close() {
      const help = stage.querySelector(".move-help");
      if (help) help.remove();
      else dismiss(top());
    },
    home() {
      const tool = top()?.tool;
      stack.forEach(w => w.minimized = true);
      commit();
      refocus(tool);
    },
    dispose() {
      observer.disconnect();
      for (const view of views.values()) view.cleanup?.();
    }
  };
}
