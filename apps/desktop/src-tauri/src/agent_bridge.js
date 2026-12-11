// What the agent bridge (agent_bridge.rs, TEAM-121) runs in the app's own interface: finding
// a button or a field the way a person would, by what it says. Only debug builds started with
// `npm run tauri:agent` ever send it; it is part of every script they send, and defines
// itself once.
window.__teamHubAgent =
  window.__teamHubAgent ||
  (() => {
    const CLICKABLE =
      'button, a[href], [role="button"], [role="tab"], [role="link"], [role="menuitem"], [role="option"], [role="switch"], [role="checkbox"], summary, label, input[type="checkbox"], input[type="radio"], input[type="button"], input[type="submit"]';
    const FIELDS = 'input:not([type="hidden"]), textarea, select';

    const squeeze = (text) => (text || '').replace(/\s+/g, ' ').trim();

    const visible = (element) => {
      if (!element.isConnected) {
        return false;
      }

      const style = window.getComputedStyle(element);

      return style.visibility !== 'hidden' && style.display !== 'none' && element.getClientRects().length > 0;
    };

    // A check box says what its label says; a button made of an input says its value.
    const says = (element) =>
      squeeze(
        element.innerText ||
          element.getAttribute('aria-label') ||
          element.getAttribute('title') ||
          (element.type === 'checkbox' || element.type === 'radio' ? labelOf(element) : element.value) ||
          '',
      );

    // `css:<selector>`, or the visible element among `candidates` whose text is `target`, or
    // failing that the one whose text contains it. Case does not matter.
    const find = (target, selector, describe) => {
      if (target.startsWith('css:')) {
        const element = document.querySelector(target.slice(4));

        if (!element) {
          throw new Error(`Nothing matches ${target.slice(4)}.`);
        }

        return element;
      }

      const wanted = squeeze(target).toLowerCase();
      const candidates = Array.from(document.querySelectorAll(selector)).filter(visible);
      const named = candidates.map((element) => [element, describe(element).toLowerCase()]);
      const exact = named.filter(([, text]) => text === wanted);
      const partial = named.filter(([, text]) => text.includes(wanted));
      const found = exact.length > 0 ? exact : partial;

      if (found.length === 0) {
        const seen = Array.from(new Set(named.map(([element]) => describe(element)).filter(Boolean))).slice(0, 40);

        throw new Error(`Nothing visible says "${target}". Visible: ${seen.map((text) => JSON.stringify(text)).join(', ') || 'nothing'}.`);
      }

      return found[0][0];
    };

    const labelOf = (field) => {
      const label = (field.labels && field.labels[0]) || field.closest('label');

      return squeeze(
        (label && label.innerText) ||
          field.getAttribute('aria-label') ||
          field.getAttribute('placeholder') ||
          field.getAttribute('name') ||
          field.getAttribute('id') ||
          '',
      );
    };

    // React keeps its own copy of a field's value: it is set the way the browser sets it, and
    // then told.
    const setValue = (field, value) => {
      const prototype =
        field instanceof HTMLTextAreaElement
          ? HTMLTextAreaElement.prototype
          : field instanceof HTMLSelectElement
            ? HTMLSelectElement.prototype
            : HTMLInputElement.prototype;

      Object.getOwnPropertyDescriptor(prototype, 'value').set.call(field, value);
      field.dispatchEvent(new Event('input', { bubbles: true }));
      field.dispatchEvent(new Event('change', { bubbles: true }));
    };

    const outline = (selector, describe, extra) =>
      Array.from(document.querySelectorAll(selector))
        .filter(visible)
        .map((element) => ({ text: describe(element), ...(extra ? extra(element) : {}) }))
        .filter((item) => item.text);

    const invoke = (command, args) => window.__TAURI_INTERNALS__.invoke(command, args);

    return {
      click(target) {
        const element = find(target, CLICKABLE, says);

        if (element.disabled || element.getAttribute('aria-disabled') === 'true') {
          throw new Error(`"${says(element)}" is disabled.`);
        }

        element.scrollIntoView({ block: 'center', inline: 'center' });
        element.click();

        return { clicked: says(element), tag: element.tagName.toLowerCase() };
      },

      fill(target, value) {
        const field = find(target, FIELDS, labelOf);

        field.scrollIntoView({ block: 'center', inline: 'center' });
        field.focus();

        if (field.type === 'checkbox' || field.type === 'radio') {
          const on = !['false', 'off', 'no', '0', ''].includes(String(value).toLowerCase());

          if (field.checked !== on) {
            field.click();
          }

          return { field: labelOf(field), checked: field.checked };
        }

        if (field instanceof HTMLSelectElement) {
          const option = Array.from(field.options).find(
            (candidate) => candidate.value === value || squeeze(candidate.text).toLowerCase() === squeeze(value).toLowerCase(),
          );

          if (!option) {
            throw new Error(`"${labelOf(field)}" has no option ${value}. Options: ${Array.from(field.options).map((candidate) => squeeze(candidate.text)).join(', ')}.`);
          }

          setValue(field, option.value);

          return { field: labelOf(field), value: option.value };
        }

        setValue(field, value);

        return { field: labelOf(field), value: field.value };
      },

      async wait(text, milliseconds) {
        const wanted = squeeze(text).toLowerCase();
        const until = Date.now() + milliseconds;

        while (!squeeze(document.body.innerText).toLowerCase().includes(wanted)) {
          if (Date.now() > until) {
            throw new Error(`The interface did not show "${text}" within ${milliseconds} ms.`);
          }

          await new Promise((resolve) => setTimeout(resolve, 100));
        }

        return { shown: text };
      },

      snapshot() {
        return {
          title: document.title,
          tabs: outline('[role="tab"], nav button, nav a', says, (element) => ({
            selected: element.getAttribute('aria-selected') === 'true' || element.getAttribute('aria-current') === 'page' || element.classList.contains('active'),
          })),
          headings: outline('h1, h2, h3', says),
          buttons: outline('button, [role="button"], a[href]', says, (element) => (element.disabled ? { disabled: true } : {})),
          fields: outline(FIELDS, labelOf, (field) => ({
            type: field.type || field.tagName.toLowerCase(),
            value: field.type === 'password' ? '…' : field.type === 'checkbox' || field.type === 'radio' ? field.checked : field.value,
          })),
          dialogs: outline('[role="dialog"], [role="alertdialog"], [role="alert"], [role="status"]', says),
          text: squeeze(document.body.innerText).slice(0, 6000),
        };
      },

      async settings(changes) {
        const now = await invoke('hub', { command: 'settings', args: null });

        if (!changes || Object.keys(changes).length === 0) {
          return now;
        }

        const unknown = Object.keys(changes).filter((name) => !(name in now));

        if (unknown.length > 0) {
          throw new Error(`No such setting: ${unknown.join(', ')}. The settings: ${Object.keys(now).join(', ')}.`);
        }

        return await invoke('hub', { command: 'save_settings', args: { ...now, ...changes } });
      },
    };
  })();
