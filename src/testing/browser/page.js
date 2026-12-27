window.__laravelBrowser ??= (() => {
  const {
    AbortController, CSS, Date, Element, Error, Event, HTMLDetailsElement, HTMLInputElement,
    HTMLLabelElement, HTMLSelectElement, HTMLSlotElement, HTMLTextAreaElement, Map, Math, Node, Number, Object, Promise,
    Reflect, Set, String, Text, XMLSerializer, addEventListener, getComputedStyle, getSelection, history, navigation,
    parseFloat, requestAnimationFrame, setTimeout,
  } = window;
  const read = (node, property) => Reflect.get(Object.getPrototypeOf(node), property, node);
  const call = (node, method, ...args) => read(node, method).apply(node, args);

  const state = { navigating: false, since: 0, left: null, held: null, marks: 0, marked: new Map() };
  // A link with a bare `download` attribute has a download request of `""`...
  navigation.addEventListener('navigate', (event) => {
    if (event.hashChange || event.downloadRequest !== null) return;
    state.navigating = true;
    state.since = Date.now();
  });
  const settled = () => {
    state.navigating = false;
  };
  navigation.addEventListener('navigatesuccess', settled);
  navigation.addEventListener('navigateerror', settled);
  addEventListener('pageshow', (event) => {
    if (event.persisted) settled();
  });

  class Failure extends Error {}
  const fail = (message) => {
    throw new Failure(message);
  };

  const unseen = /[\u00ad\u061c\u200b-\u200f\u202a-\u202e\u2060-\u2064\u2066-\u2069\ufeff]/g;
  const normalize = (text) => String(text ?? '').replace(unseen, '').normalize('NFC').replace(/\s+/g, ' ').trim();
  const skipped = 'head, script, style, noscript, template';
  const isSkipped = (element) => call(element, 'matches', skipped);
  const descendants = (root) => [
    ...(read(root, 'shadowRoot') ? descendants(read(root, 'shadowRoot')) : []),
    ...[...call(root, 'querySelectorAll', '*')].flatMap((element) => [element, ...(read(element, 'shadowRoot') ? descendants(read(element, 'shadowRoot')) : [])]),
  ];
  const isRemoved = (element) => (getComputedStyle(element).display === 'contents' ? !isVisible(element) : isUnseen(element));
  const showsOwnText = (element) =>
    getComputedStyle(element).visibility === 'visible' && !(element instanceof HTMLDetailsElement && !element.open);
  // Chrome updates every range on each change of the page, so thousands of them would block it...
  const textRange = document.createRange();
  const isDrawn = (text) => {
    if (text.parentNode instanceof HTMLOptionElement) return true;
    textRange.selectNodeContents(text);
    return textRange.getClientRects().length > 0;
  };
  const edgeOf = (element) => {
    const { display } = getComputedStyle(element);
    if (read(element, 'localName') === 'br') return display === 'none' ? '' : ' ';
    return /^(inline|ruby|contents|none)/.test(display) ? '' : '\0';
  };
  const readings = (text) => (text.includes('\0') ? [' ', ''].map((edge) => text.replaceAll('\0', edge)) : [text]);
  const isText = (node) => node.nodeType === Node.TEXT_NODE;
  const isRead = (node) => read(node, 'nodeType') === Node.ELEMENT_NODE && !isSkipped(node);
  const walk = (root, shown, say, enter) => {
    const apart = [];
    const rest = [root];
    while (rest.length > 0) {
      const next = rest.pop();
      if (typeof next === 'function') {
        next();
        continue;
      }
      if (isText(next)) {
        if ((!shown || next.nodeValue.trim() === '' || isDrawn(next)) && say(next.nodeValue) === false) break;
        continue;
      }
      rest.push(enter(next));
      const ownText = !shown || showsOwnText(next);
      const nodes = [...read(next, 'childNodes'), ...(read(next, 'shadowRoot')?.childNodes ?? [])].reverse();
      if (shown && isRemoved(next)) {
        // An element with `display: contents` can be clipped away while something inside it shows...
        if (getComputedStyle(next).display === 'contents') apart.push(...nodes.filter(isRead));
      } else if (next instanceof HTMLInputElement && ['button', 'submit', 'reset'].includes(next.type)) {
        if (ownText) say(next.value);
      } else {
        const labeled = next instanceof HTMLLabelElement ? next.control : null;
        for (const node of nodes) {
          if (node === labeled) apart.push(node);
          else if (isText(node) ? ownText : isRead(node)) rest.push(node);
        }
      }
    }
    return apart;
  };

  const ignoringCase = (text) => normalize(text).toLowerCase().toUpperCase();
  // The letters of a text are those of its parts, wherever it's split and however the edges between them are read...
  const lettersOf = (text, simplify) => (text.trim() === '' ? '' : simplify(text).normalize('NFD').replace(/[ \p{M}]/gu, ''));
  const textOf = (element, shown = false, limit = Infinity) => {
    let text = '';
    let letters = 0;
    const say = (part) => {
      text += part;
      // A text that is already too long can't be the one to find...
      if (limit < Infinity) letters += lettersOf(part, normalize).length;
      return letters <= limit;
    };
    const enter = (inner) => {
      const edge = inner === element ? '' : edgeOf(inner);
      text += edge;
      return () => {
        text += edge;
      };
    };
    walk(element, shown, say, enter);
    return text;
  };
  const shownTextOf = (element) => normalize(readings(textOf(element, true))[0]);

  const scan = (roots, shown, simplify) => {
    let letters = '';
    const spans = new Map();
    const say = (part) => {
      letters += lettersOf(part, simplify);
    };
    const rest = [...roots].reverse();
    while (rest.length > 0) {
      const root = rest.pop();
      if (spans.has(root) || call(root, 'closest', skipped)) continue;
      const enter = (element) => {
        const start = letters.length;
        return () => spans.set(element, { start, end: letters.length, isApart: element === root });
      };
      rest.push(...walk(root, shown, say, enter));
    }
    return { letters, spans };
  };
  const holderOf = (element) => read(element, 'parentElement') ?? read(element, 'parentNode').host;
  const innermost = (spans, matches) => {
    const around = new Set();
    const found = new Set();
    for (const [element, span] of spans) {
      if (!around.has(element)) {
        if (!matches(element, span)) continue;
        found.add(element);
      }
      if (span.isApart) found.delete(holderOf(element));
      else around.add(holderOf(element));
    }
    return found;
  };
  const containing = (roots, needle, shown = false) => {
    const [wanted, wantedLetters] = [ignoringCase(needle), lettersOf(needle, ignoringCase)];
    const { letters, spans } = scan(roots, shown, ignoringCase);
    const nextAt = (from) => {
      const at = letters.indexOf(wantedLetters, from);
      return at < from ? Infinity : at;
    };
    const places = [];
    let next = nextAt(0);
    return innermost(spans, (element, { start, end }) => {
      for (; next + wantedLetters.length <= end; next = nextAt(next + 1)) places.push(next);
      let isPlace = false;
      // Letters whose spaces don't match in one element don't match in those around it either, so try each place once...
      for (; places.at(-1) >= start; places.pop()) isPlace = true;
      return isPlace && readings(textOf(element, shown)).some((text) => ignoringCase(text).includes(wanted));
    });
  };
  const withText = (needle) => {
    const root = document.documentElement;
    const [wanted, wantedLetters] = [normalize(needle), lettersOf(needle, normalize)];
    const { letters, spans } = scan([root], false, normalize);
    const isInOrder = (letters) => {
      let at = 0;
      return [...wantedLetters].every((letter) => (at = letters.indexOf(letter, at) + 1) > 0);
    };
    // Reading what an element shows is slow, so go down only while the whole text has the letters in order and nothing hides it...
    const unshown = new Set();
    for (const [element, { start, end, isApart }] of [...spans].reverse()) {
      const isInside = !isApart && unshown.has(holderOf(element));
      if (isInside || !isInOrder(letters.slice(start, end)) || isUnseen(element)) unshown.add(element);
    }
    const hasText = (element, shown) => readings(textOf(element, shown, wantedLetters.length)).some((text) => normalize(text) === wanted);
    const shown = innermost(spans, (element) => !unshown.has(element) && hasText(element, true));
    const whole = innermost(spans, (element, { start, end }) => letters.slice(start, end) === wantedLetters && hasText(element, false));
    const elements = [root, ...descendants(root)];
    const found = [shown, whole].flatMap((matching) => elements.filter((element) => matching.has(element)));
    return [...new Set(found)];
  };

  const isCss = (selector) => {
    if (['#', '.', '['].some((prefix) => selector.startsWith(prefix))) return true;
    if (selector.endsWith('[]')) return false;
    if (!/[\[\]#>+~:*|^,=()]/.test(selector) && !/\.[a-zA-Z_-][a-zA-Z0-9_-]*/.test(selector)) return false;
    // A name such as `address[street]` or a text such as `first.txt` has this punctuation too, so it's CSS only when it matches...
    try {
      return document.querySelector(selector) !== null || all(selector).length > 0;
    } catch {
      return false;
    }
  };
  const quote = (value) => `"${String(value).replace(/\\/g, '\\\\').replace(/"/g, '\\"')}"`;
  const all = (css) => {
    try {
      const roots = descendants(document).flatMap((element) => read(element, 'shadowRoot') ?? []);
      return [document, ...roots].flatMap((root) => [...root.querySelectorAll(css)]);
    } catch {
      return fail(`\`${css}\` isn't a valid CSS selector`);
    }
  };

  const find = (selector, value = null) => {
    const marked = state.marked.get(selector);
    if (marked !== undefined) return read(marked.element, 'isConnected') ? [marked.element] : [];
    const withValue = value === null ? '' : `[value=${quote(value)}]`;
    if (isCss(selector)) return all(selector).filter((element) => value === null || call(element, 'getAttribute', 'value') === value);
    if (selector.startsWith('@')) {
      const id = quote(selector.replaceAll('@', ''));
      return all(`[data-testid=${id}]${withValue}, [data-test=${id}]${withValue}`);
    }
    for (const attribute of ['id', 'name']) {
      const found = all(`[${attribute}=${quote(selector)}]${withValue}`);
      if (found.length > 0) return found;
    }
    if (value !== null) return [];
    return withText(selector);
  };

  const describe = (selector, value = null) =>
    value === null ? `\`${selector}\`` : `\`${selector}\` with the value \`${value}\``;
  const noMatch = (selector, value = null) => {
    let message = `no element matches ${describe(selector, value)}`;
    if (!isCss(selector) && !selector.startsWith('@')) {
      try {
        if (document.querySelector(selector) !== null) {
          message += `. A selector without CSS punctuation matches an id, a name, or text, not a tag: write \`:is(${selector})\` to use it as CSS`;
        }
      } catch {}
    }
    return fail(message);
  };
  const matching = (selector, value = null) => {
    const found = find(selector, value);
    return found.length > 0 ? found : noMatch(selector, value);
  };
  const first = (selector, value = null) => matching(selector, value)[0];

  // Content of a closed `<details>` keeps its box, but `checkVisibility` sees that it's skipped...
  const hasBox = (element) => {
    const { width, height } = call(element, 'getBoundingClientRect');
    const isLine = call(element, 'matches', 'line, path, polyline') && getComputedStyle(element).stroke !== 'none';
    return (isLine ? width > 0 || height > 0 : width > 0 && height > 0) && call(element, 'checkVisibility', { visibilityProperty: true });
  };
  const isUnseen = (element) =>
    getComputedStyle(element).display === 'contents' ? isUnseen(parentOf(element)) : !call(element, 'checkVisibility', { opacityProperty: true });
  const containerOf = (element) =>
    ['absolute', 'fixed'].includes(getComputedStyle(element).position) ? (element.offsetParent ?? null) : parentOf(element);
  const sidesOf = (element) => {
    const box = call(element, 'getBoundingClientRect');
    return [
      [box.left, box.right],
      [box.top, box.bottom],
    ];
  };
  const isClipped = (element) => {
    let sides = sidesOf(element);
    const smallest = sides.map(([start, end]) => Math.min(1, end - start));
    for (let around = containerOf(element); around !== null; around = containerOf(around)) {
      // The window scrolls to what overflows the page...
      if (around === document.body || around === document.documentElement) return false;
      const { display, overflowX, overflowY } = getComputedStyle(around);
      if (display === 'contents' || (display === 'inline' && !(around instanceof SVGElement))) continue;
      const outer = sidesOf(around);
      sides = sides.map(([start, end], axis) => {
        const overflow = [overflowX, overflowY][axis];
        if (overflow === 'visible') return [start, end];
        return ['auto', 'scroll'].includes(overflow) ? outer[axis] : [Math.max(start, outer[axis][0]), Math.min(end, outer[axis][1])];
      });
      if (sides.some(([start, end], axis) => end - start < smallest[axis])) return true;
    }
    return false;
  };
  const hasShownText = (node) => {
    const range = document.createRange();
    range.selectNodeContents(node);
    const box = range.getBoundingClientRect();
    return box.width > 0 && box.height > 0 && getComputedStyle(node.parentElement ?? node.getRootNode().host).visibility === 'visible';
  };
  const contentsOf = (element) => {
    const assigned = element instanceof HTMLSlotElement ? element.assignedNodes() : [];
    return assigned.length > 0 ? assigned : [...read(read(element, 'shadowRoot') ?? element, 'childNodes')];
  };
  const isVisible = (element) =>
    getComputedStyle(element).display === 'contents'
      ? contentsOf(element).some((node) =>
          node instanceof Element ? isVisible(node) : node instanceof Text && hasShownText(node) && !isUnseen(element),
        )
      : hasBox(element) && !isUnseen(element) && !isClipped(element);
  const shows = (roots, text) => [...containing(roots, text, true)].some(isVisible);
  const controls = 'a[href], button, input, select, textarea, option, optgroup, [contenteditable], [role]';
  const isDisabled = (element) => {
    const aria = call(element, 'matches', controls) ? call(element, 'closest', '[aria-disabled=true], [aria-disabled=false]') : element;
    if (aria && call(aria, 'getAttribute', 'aria-disabled') === 'true') return true;
    return call(element, 'matches', ':disabled');
  };
  const isFocused = (element) => [element, controlOf(element)].some((target) => call(target, 'getRootNode').activeElement === target);
  const isRichText = (element) => read(element, 'isContentEditable') === true;
  const richTextOf = (element) => read(element, 'innerText').replace(/\n$/, '').replace(/\u00a0/g, ' ');
  const isCaretAtEnd = (element) => {
    const { anchorNode, anchorOffset, isCollapsed } = getSelection();
    if (!isCollapsed || !call(element, 'contains', anchorNode)) return false;
    const rest = document.createRange();
    rest.selectNodeContents(element);
    rest.setStart(anchorNode, anchorOffset);
    const after = rest.cloneContents();
    const breaks = after.querySelectorAll('br').length;
    const last = [...call(element, 'querySelectorAll', 'br')].at(-1);
    return (
      after.textContent === '' &&
      after.querySelector('img, hr, input, video, [contenteditable]') === null &&
      (breaks === 0 || (breaks === 1 && last.parentNode.contains(anchorNode)))
    );
  };
  const inputValue = (element) => {
    if ([HTMLInputElement, HTMLTextAreaElement, HTMLSelectElement].some((type) => element instanceof type)) return element.value;
    return isRichText(element)
      ? richTextOf(element)
      : fail("the element isn't an input, select, or text area, and its content isn't editable, so it has no value");
  };
  const selectedValues = (element) =>
    element instanceof HTMLSelectElement && element.multiple
      ? [...element.selectedOptions].map((option) => option.value)
      : [inputValue(element)];
  const buttons = 'button, input[type=submit], input[type=button], input[type=reset], [role=button], a[href]';
  const links = (link) => {
    const selector = 'a, [role=link]';
    if (isCss(link) || link.startsWith('@')) return find(link).filter((element) => call(element, 'matches', selector));
    return all(selector).filter((element) => [textOf(element, true), textOf(element)].flatMap(readings).some((text) => normalize(text) === normalize(link)));
  };
  const untypeable = ['date', 'datetime-local', 'month', 'week', 'time', 'color', 'range'];
  const canHold = (element, value) => {
    if (element.type === 'color') return CSS.supports('color', value);
    const copy = element.cloneNode();
    copy.value = value;
    return copy.value !== '' && (element.type !== 'range' || Number(copy.value) === Number(value));
  };

  const takesFocus = (element) => {
    for (let target = element; target !== null; target = isRichText(target) ? read(target, 'parentElement') : null) {
      call(target, 'focus');
      if (isFocused(target)) return true;
    }
    return false;
  };
  const actionable = {
    attached: [() => true, 'attached'],
    visible: [hasBox, 'visible'],
    focused: [(element) => hasBox(element) && takesFocus(element), 'visible and focused'],
    enabled: [(element) => hasBox(element) && !isDisabled(element), 'visible and enabled'],
    checkable: [(element) => hasBox(element) && ![element, controlOf(element)].some(isDisabled), 'visible and enabled'],
    selectable: [(element) => hasBox(element) && !isDisabled(element) && takesFocus(element), 'visible, enabled, and focused'],
    editable: [
      (element) => hasBox(element) && !isDisabled(element) && !read(element, 'readOnly') && takesFocus(element),
      'visible, enabled, editable, and focused',
    ],
  };

  const controlOf = (element) => (call(element, 'matches', controls) ? element : (call(element, 'closest', 'label')?.control ?? element));

  const aroundTextOf = (element) =>
    [...read(element, 'childNodes')].find((node) => node instanceof Text && node.assignedSlot !== null)?.assignedSlot ?? element;
  const buttonAround = (element) => {
    for (let around = aroundTextOf(element); around !== null; around = parentOf(around)) {
      if (call(around, 'matches', buttons)) return around;
    }
    return null;
  };

  const isField = (element) => call(element, 'matches', 'input, select, textarea, [contenteditable]') || hasCheckedRole(element);
  const fieldsOrLabels = (selector, value) => {
    const found = matching(selector, value);
    const fields = isCss(selector) ? [] : found.filter((element) => isField(controlOf(element)));
    return fields.length > 0 ? fields : found;
  };
  const targets = (selector, value, target) => {
    if (target === 'checkbox') return fieldsOrLabels(selector, value);
    if (target === 'field') return fieldsOrLabels(selector, value).map(controlOf);
    const found = matching(selector, value);
    if (target === 'button') {
      const pressable = found.map(buttonAround).filter((element) => element !== null);
      if (pressable.length > 0) return pressable;
    }
    return found;
  };
  const usable = (selector, value, need, target) => {
    const found = targets(selector, value, target);
    const [isUsable, wanted] = actionable[need];
    const [subject, verb] = found.length === 1 ? ['the element', "isn't"] : [`none of the ${found.length} elements`, 'is'];
    return found.find(isUsable) ?? fail(`${subject} matching ${describe(selector, value)} ${verb} ${wanted}`);
  };
  const shownButton = (button) => {
    const found = targets(button, null, 'button');
    return found.find(hasBox) ?? found[0];
  };

  const middle = (box) => [box.x + box.width / 2, box.y + box.height / 2];
  const pointIn = (element, [x, y]) => {
    const box = call(element, 'getBoundingClientRect');
    return [box.x + x, box.y + y];
  };
  const elementAt = ([x, y]) => {
    let hit = document.elementFromPoint(x, y);
    for (let inner = hit; inner && read(inner, 'shadowRoot'); ) {
      inner = read(inner, 'shadowRoot').elementFromPoint(x, y);
      if (inner === null || inner === hit) break;
      hit = inner;
    }
    return hit;
  };
  const parentOf = (element) => read(element, 'assignedSlot') ?? read(element, 'parentElement') ?? call(element, 'getRootNode').host ?? null;
  const reaches = (element, point) => {
    const [x, y] = point;
    if (x < 0 || y < 0 || x >= window.innerWidth || y >= window.innerHeight) return false;
    // A click anywhere on a button counts as one on the label or icon inside it...
    const target = call(element, 'matches', controls) ? element : (call(element, 'closest', 'a, button, label, [role=button]') ?? element);
    const hit = elementAt(point);
    for (let above = hit && aroundTextOf(hit); above !== null; above = parentOf(above)) if (above === target) return true;
    return hit !== null && call(hit, 'closest', 'a, button, label')?.control === element;
  };
  const hitPoint = (element, position) => {
    if (position) return [pointIn(element, position)].find((point) => reaches(element, point)) ?? null;
    const labels = isBox(element) ? [...element.labels] : [];
    const parts = labels.map((label) => {
      const range = document.createRange();
      range.selectNodeContents(label);
      return range;
    });
    const lines = [element, ...labels, ...parts].flatMap((target) => [...call(target, 'getClientRects')]).filter((box) => box.width > 0 && box.height > 0).map(middle);
    return [middle(call(element, 'getBoundingClientRect')), ...lines].find((point) => reaches(element, point)) ?? null;
  };
  const reveal = (element, position) => {
    if (hitPoint(element, position) !== null) return;
    if (!position) return call(element, 'scrollIntoView', { block: 'center', inline: 'center', behavior: 'instant' });
    const scrollTo = (around, [centerX, centerY]) => {
      const [x, y] = pointIn(element, position);
      around.scrollBy({ left: x - centerX, top: y - centerY, behavior: 'instant' });
    };
    for (let around = parentOf(element); around !== null; around = parentOf(around)) {
      if (around !== document.body && around !== document.documentElement) scrollTo(around, middle(call(around, 'getBoundingClientRect')));
    }
    scrollTo(window, [window.innerWidth / 2, window.innerHeight / 2]);
  };
  // A hidden tab may never run an animation frame...
  const nextFrame = () =>
    Promise.race([new Promise(requestAnimationFrame), new Promise((resolve) => setTimeout(resolve, 100))]);
  const latest = (selector) => {
    const marked = state.marked.get(selector);
    if (marked !== undefined && !read(marked.element, 'isConnected')) {
      try {
        marked.element = marked.lookUp();
      } catch {
        // The step starts over when the element is gone...
      }
    }
    return first(selector);
  };
  const steadyPoint = async (selector, position) => {
    for (let frame = 0; ; frame++) {
      const element = latest(selector);
      reveal(element, position);
      const before = hitPoint(element, position);
      await nextFrame();
      const after = hitPoint(latest(selector), position);
      if (String(before) === String(after) || frame === 30) return after;
    }
  };
  const tag = (element) => `\`<${read(element, 'localName')}${read(element, 'id') ? `#${read(element, 'id')}` : ''}>\``;
  const field = (selector, value) => {
    const found = fieldsOrLabels(selector, value);
    return controlOf(found.find((element) => hasBox(element) || hasBox(controlOf(element))) ?? found[0]);
  };
  const hasCheckedRole = (element) => ['checkbox', 'radio', 'switch', 'menuitemcheckbox', 'menuitemradio'].includes(call(element, 'getAttribute', 'role'));
  const isBox = (element) => element instanceof HTMLInputElement && ['checkbox', 'radio'].includes(element.type);
  const isChecked = (element) =>
    isBox(element) ? element.checked : hasCheckedRole(element) && call(element, 'getAttribute', 'aria-checked') === 'true';
  const checkableIn = (elements, selector, value) => {
    const found = elements.filter((element) => isBox(element) || hasCheckedRole(element));
    return found.length > 0 ? found : fail(`${describe(selector, value)} isn't a checkbox or radio button`);
  };
  const checkable = (selector, value) => checkableIn([field(selector, value)], selector, value)[0];

  const mark = (lookUp, keep) => {
    const element = lookUp();
    if (!keep) state.marked.clear();
    const selector = `[data-laravel-browser="${++state.marks}"]`;
    state.marked.set(selector, { element, lookUp });
    return selector;
  };

  const check = (passes, message) => (passes ? null : fail(message));
  const checkReady = () =>
    check(document.readyState === 'complete' || window.__laravelBrowserReady === document, 'the page is still loading');

  const operations = {
    ready: () => null,
    // Wait two timer turns, so a navigation from a zero-delay timer has begun...
    settled: async () => {
      await new Promise((resolve) => setTimeout(() => setTimeout(resolve, 0), 0));
      checkReady();
      return state.navigating ? state.since : null;
    },
    dropped: () => {
      state.navigating = false;
      return null;
    },
    traverse: (delta) => {
      const canGo = delta < 0 ? navigation.canGoBack : navigation.canGoForward;
      if (!canGo && history.length - navigation.entries().length <= 1) return null;
      const left = (state.left = Math.random().toString(36).slice(2));
      const listening = new AbortController();
      const moved = () => {
        state.left = null;
        listening.abort();
      };
      navigation.addEventListener('currententrychange', (event) => event.navigationType === 'traverse' && moved(), { signal: listening.signal });
      navigation.addEventListener('navigateerror', moved, { signal: listening.signal });
      // Leave after this reply, or the page would lose it...
      setTimeout(() => history.go(delta), 0);
      return [canGo, left];
    },
    traversed: (canGo, left) => {
      checkReady();
      if (state.left !== left) return true;
      return fail(state.navigating ? 'the page is still loading' : "the browser didn't move through its history");
    },
    locate: (selector, value, need, target, keep) => {
      const lookUp = () => {
        const element = usable(selector, value, need, target);
        if (need !== 'attached') reveal(element);
        return target === 'checkbox' ? controlOf(element) : element;
      };
      return mark(lookUp, keep);
    },
    hold: (selector) => {
      state.held = first(selector);
      return null;
    },
    setValue: (selector, value) => {
      const element = first(selector);
      const type = element instanceof HTMLInputElement ? HTMLInputElement : element instanceof HTMLTextAreaElement ? HTMLTextAreaElement : null;
      if (type === null && !isRichText(element)) fail("the element isn't an input or text area, and its content isn't editable");
      if (value !== '' && ['number', ...untypeable].includes(element.type) && !canHold(element, value)) {
        fail(`\`${value}\` isn't a valid value for an input of the type \`${element.type}\``);
      }
      element.focus();
      if (type === null) {
        getSelection().selectAllChildren(element);
        if (value !== '') return value;
        document.execCommand('delete');
        return null;
      }
      if (value !== '' && !untypeable.includes(element.type)) {
        element.select();
        const isTooLong = element.maxLength >= 0 && value.length > element.maxLength;
        if (type === HTMLInputElement || value.split('\n').length <= 100 || isTooLong) return value;
        // Chrome takes seconds to type thousands of lines, so type only the last one, for the events that typing sends...
        const lastLine = value.slice(0, -1).lastIndexOf('\n') + 1;
        element.setRangeText(value.slice(0, lastLine), 0, element.value.length, 'end');
        return value.slice(lastLine);
      }
      Object.getOwnPropertyDescriptor(type.prototype, 'value').set.call(element, value);
      element.dispatchEvent(new Event('input', { bubbles: true }));
      element.dispatchEvent(new Event('change', { bubbles: true }));
      return null;
    },
    select: (selector, wanted) => {
      const element = first(selector);
      if (!(element instanceof HTMLSelectElement)) fail("the element isn't a select");
      const options = [...element.options];
      const chosen = wanted.map((value) => {
        const option = options.find((option) => option.value === value) ?? options.find((option) => normalize(option.label) === normalize(value));
        if (option === undefined) fail(`the select has no option with the value or label \`${value}\``);
        return isDisabled(option) ? fail(`the option \`${value}\` is disabled`) : option;
      });
      element.focus();
      element.selectedIndex = -1;
      for (const option of chosen) option.selected = true;
      element.dispatchEvent(new Event('input', { bubbles: true }));
      element.dispatchEvent(new Event('change', { bubbles: true }));
      return null;
    },
    isChecked: (selector) => isChecked(checkable(selector)),
    text: (selector) => read(first(selector), 'textContent') ?? '',
    value: (selector) => inputValue(field(selector)),
    attribute: (selector, attribute) => call(first(selector), 'getAttribute', attribute),
    url: () => location.href,
    title: () => read(document, 'title'),
    content: () =>
      [...read(document, 'childNodes')]
        .map((node) => (node === document.documentElement ? read(node, 'outerHTML') : new XMLSerializer().serializeToString(node)))
        .join(''),
    isRichText: (selector) => isRichText(first(selector)),
    caretToEnd: (selector) => {
      const element = first(selector);
      call(element, 'focus');
      if (isRichText(element)) {
        if (isCaretAtEnd(element)) return null;
        getSelection().selectAllChildren(element);
        getSelection().collapseToEnd();
        return null;
      }
      getSelection().modify('move', 'forward', 'documentboundary');
      return null;
    },
    aim: async (selector, position) => {
      const point = await steadyPoint(selector, position);
      if (point === null) {
        const element = latest(selector);
        const hit = elementAt(position ? pointIn(element, position) : middle(call(element, 'getBoundingClientRect')));
        fail(`a click would miss the element, ${hit === null ? "since it's outside the window" : `and land on ${tag(hit)} instead`}`);
      }
      return point;
    },

    holds: (selector, point) => check(reaches(latest(selector), point), 'a click would miss the element, since it moved away from the pointer'),

    see: (text) =>
      check(shows([document.documentElement], text), `expected to see \`${text}\`, but it isn't on the page or isn't visible`),
    dontSee: (text) =>
      check(!shows([document.documentElement], text), `expected not to see \`${text}\`, but it's on the page`),
    seeIn: (selector, text) =>
      check(shows(matching(selector), text), `expected to see \`${text}\` in ${describe(selector)}, but it isn't there or isn't visible`),
    dontSeeIn: (selector, text) =>
      check(containing(matching(selector), text).size === 0, `expected not to see \`${text}\` in ${describe(selector)}, but it's there`),
    seeAnythingIn: (selector) =>
      check(shownTextOf(first(selector)) !== '', `expected ${describe(selector)} to contain some text, but it's empty`),
    seeNothingIn: (selector) => {
      const text = shownTextOf(first(selector));
      return check(text === '', `expected ${describe(selector)} to be empty, but it contains \`${text}\``);
    },
    count: (selector, expected) => {
      const count = find(selector).length;
      return check(count === expected, `expected ${expected} elements to match ${describe(selector)}, but ${count} do`);
    },
    sourceHas: (code) => check(operations.content().includes(code), `expected the page source to contain \`${code}\`, but it doesn't`),
    sourceMissing: (code) => check(!operations.content().includes(code), `expected the page source not to contain \`${code}\`, but it does`),
    sourceInHas: (selector, code) =>
      check(read(first(selector), 'innerHTML').includes(code), `expected the source of ${describe(selector)} to contain \`${code}\`, but it doesn't`),
    sourceInMissing: (selector, code) =>
      check(!read(first(selector), 'innerHTML').includes(code), `expected the source of ${describe(selector)} not to contain \`${code}\`, but it does`),
    seeLink: (link) => check(links(link).some(isVisible), `expected to see the link ${describe(link)}, but it isn't on the page or isn't visible`),
    dontSeeLink: (link) => check(links(link).length === 0, `expected not to see the link ${describe(link)}, but it's on the page`),
    checked: (selector, value) => check(isChecked(checkable(selector, value)), `expected ${describe(selector, value)} to be checked, but it isn't`),
    notChecked: (selector, value) => check(!isChecked(checkable(selector, value)), `expected ${describe(selector, value)} not to be checked, but it is`),
    indeterminate: (selector, value) => {
      const element = checkable(selector, value);
      const isIndeterminate = isBox(element) ? !element.checked && element.indeterminate : element.getAttribute('aria-checked') === 'mixed';
      return check(isIndeterminate, `expected ${describe(selector, value)} to be indeterminate, but it isn't`);
    },
    radioSelected: (selector, value) =>
      check(isChecked(field(selector, value)), `expected the radio button ${describe(selector, value)} to be selected, but it isn't`),
    radioNotSelected: (field, value) =>
      check(
        !checkableIn(matching(field, value).map(controlOf), field, value).some(isChecked),
        value === null
          ? `expected no radio button in ${describe(field)} to be selected, but one is`
          : `expected the radio button ${describe(field, value)} not to be selected, but it is`,
      ),
    selected: (selector, value) => {
      const actual = selectedValues(field(selector));
      const found = actual.map((value) => `\`${value}\``).join(', ') || 'nothing';
      return check(actual.includes(value), `expected \`${value}\` to be selected in ${describe(selector)}, but ${found} ${actual.length > 1 ? 'are' : 'is'}`);
    },
    notSelected: (selector, value) =>
      check(!selectedValues(field(selector)).includes(value), `expected \`${value}\` not to be selected in ${describe(selector)}, but it is`),
    hasValue: (selector, value) => {
      const actual = inputValue(field(selector));
      return check(actual === value, `expected ${describe(selector)} to have the value \`${value}\`, but it has \`${actual}\``);
    },
    valueIsNot: (selector, value) =>
      check(inputValue(field(selector)) !== value, `expected ${describe(selector)} not to have the value \`${value}\`, but it does`),
    hasAttribute: (selector, attribute, value) => {
      const actual = call(first(selector), 'getAttribute', attribute);
      return check(actual === value, `expected ${describe(selector)} to have \`${attribute}\` set to \`${value}\`, but it's ${actual === null ? 'missing' : `\`${actual}\``}`);
    },
    attributeMissing: (selector, attribute) => {
      const actual = call(first(selector), 'getAttribute', attribute);
      return check(actual === null, `expected ${describe(selector)} not to have \`${attribute}\`, but it's \`${actual}\``);
    },
    attributeContains: (selector, attribute, value) => {
      const actual = call(first(selector), 'getAttribute', attribute);
      return check(actual !== null && actual.includes(value), `expected \`${attribute}\` of ${describe(selector)} to contain \`${value}\`, but it's ${actual === null ? 'missing' : `\`${actual}\``}`);
    },
    attributeDoesntContain: (selector, attribute, value) => {
      const actual = call(first(selector), 'getAttribute', attribute);
      return check(actual === null || !actual.includes(value), `expected \`${attribute}\` of ${describe(selector)} not to contain \`${value}\`, but it's \`${actual}\``);
    },
    visible: (selector) => check(find(selector).some(isVisible), `expected ${describe(selector)} to be visible, but it isn't`),
    missing: (selector) => check(!find(selector).some(isVisible), `expected ${describe(selector)} not to be visible, but it is`),
    present: (selector) => check(find(selector).length > 0, `expected ${describe(selector)} to be on the page, but it isn't`),
    notPresent: (selector) => check(find(selector).length === 0, `expected ${describe(selector)} not to be on the page, but it is`),
    enabled: (selector) => check(!isDisabled(field(selector)), `expected ${describe(selector)} to be enabled, but it's disabled`),
    disabled: (selector) => check(isDisabled(field(selector)), `expected ${describe(selector)} to be disabled, but it's enabled`),
    buttonEnabled: (button) =>
      check(!isDisabled(shownButton(button)), `expected ${describe(button)} to be enabled, but it's disabled`),
    buttonDisabled: (button) =>
      check(isDisabled(shownButton(button)), `expected ${describe(button)} to be disabled, but it's enabled`),
    focused: (selector) => check(find(selector).some(isFocused), `expected ${describe(selector)} to be focused, but it isn't`),
    notFocused: (selector) => check(!find(selector).some(isFocused), `expected ${describe(selector)} not to be focused, but it is`),
    noBrokenImages: () => {
      const broken = all('img[src], img[srcset], picture > img').filter((image) => !image.complete || image.naturalWidth === 0);
      for (const image of broken.filter((image) => image.loading === 'lazy')) {
        image.loading = 'eager';
        image.loading = 'lazy';
      }
      const names = broken.map((image) => (image.currentSrc ? `\`${image.currentSrc}\`` : tag(image)));
      return check(broken.length === 0, `expected every image to load, but ${names.join(', ')} didn't`);
    },
  };

  state.run = async (name, args) => {
    // Never answer from a closing tab, so the driver goes on in the next one...
    if (window.closed) return new Promise(() => {});
    // The page focuses an `autofocus` element when it first renders, which can be after it loads...
    if (document.querySelector('[autofocus]')) await (state.rendered ??= new Promise(requestAnimationFrame));
    if (document.querySelector('script[data-page][type="application/json"]') && document.querySelector('script[src], script[type=module]')) {
      await (state.saved ??= Promise.race([window.__laravelBrowserInertia, new Promise((resolve) => setTimeout(resolve, 5000))]));
    }

    try {
      return { ok: (await operations[name](...args)) ?? null };
    } catch (error) {
      if (error instanceof Failure) return { fail: error.message };
      return { fail: `the page failed to run \`${name}\`: ${error}` };
    }
  };
  return state;
})();
// A new tab can keep its window for the next document, so keep which document has run its `defer` and module scripts...
document.addEventListener('DOMContentLoaded', () => (window.__laravelBrowserReady = document), { once: true });
window.__laravelBrowserInertia ??= new Promise((resolve) => {
  document.addEventListener('inertia:navigate', resolve, { once: true });
  addEventListener('unhandledrejection', resolve, { once: true });
  addEventListener(
    'error',
    ({ target, filename }) => {
      // The browser hides the file of an error in another origin's script, such as a widget's...
      const failed = target === window ? filename !== '' : target instanceof HTMLScriptElement && target.type === 'module';
      if (failed) resolve();
    },
    true,
  );
});
