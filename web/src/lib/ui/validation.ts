import { t } from "../i18n";

export function wholeNumberError(value: number, min: number, max: number) {
  return Number.isInteger(value) && value >= min && value <= max
    ? undefined
    : t("form-whole-range", { min: String(min), max: String(max) });
}

let sequence = 0;
const control = "input:not(:disabled, [type=hidden]), textarea:not(:disabled), select:not(:disabled)";
const clear = new WeakMap<HTMLElement, () => void>();

function mark(field: HTMLElement, message: string, before = false) {
  clear.get(field)?.();
  const note = document.createElement("span");
  note.className = "field-error";
  note.id = "field-error-" + ++sequence;
  note.setAttribute("role", "alert");
  const description = field.getAttribute("aria-describedby");
  const invalid = field.getAttribute("aria-invalid");
  field.setAttribute("aria-invalid", "true");
  field.setAttribute("aria-describedby", note.id);
  const wrapper = field.closest(".field");
  const group = field.closest(".body, form, [data-form]") ?? field.parentElement!;
  if (before) {
    group.prepend(note);
    group.addEventListener("change", reset, { once: true });
  } else if (wrapper) wrapper.append(note);
  else (field.matches("[type=checkbox]") ? field.closest("label") ?? field : field).after(note);
  note.textContent = message;
  function reset() {
    note.remove();
    if (field.getAttribute("aria-describedby") === note.id) {
      if (description) field.setAttribute("aria-describedby", description);
      else field.removeAttribute("aria-describedby");
      if (invalid) field.setAttribute("aria-invalid", invalid);
      else field.removeAttribute("aria-invalid");
    }
    group.removeEventListener("change", reset);
    field.removeEventListener("input", reset);
    field.removeEventListener("change", reset);
    field.removeEventListener("click", reset);
    clear.delete(field);
  }
  clear.set(field, reset);
  field.addEventListener("input", reset);
  field.addEventListener("change", reset);
  if (field.matches("button")) field.addEventListener("click", reset);
}

export function clearErrors(root: HTMLElement) {
  for (const field of root.querySelectorAll<HTMLElement>('[aria-invalid="true"]')) clear.get(field)?.();
  for (const note of root.querySelectorAll(".field-error")) note.remove();
}

export function explain(root: HTMLElement, reason: boolean | string = true) {
  clearErrors(root);
  const fields = [...root.querySelectorAll<HTMLElement>("[data-need]")].filter(f =>
    !f.matches(":disabled") && !f.closest("[inert], [hidden], dialog:not([open])") &&
    (!f.closest("[data-form]") || f.closest("[data-form]") === root || root.matches("form"))
  );
  if (!fields.length && typeof reason !== "string") {
    for (const f of root.querySelectorAll<HTMLInputElement | HTMLTextAreaElement>(control)) {
      if (f.closest("dialog:not([open]), [inert], [hidden]") || (f.closest("[data-form]") && !root.matches("form, [data-form]"))) continue;
      if (f.matches('[aria-invalid=true]') || (!f.value.trim() && !f.matches('[type=checkbox],[type=radio],[readonly]'))) fields.push(f);
    }
  }
  for (const field of fields) {
    const label = field.closest(".field")?.querySelector("label")?.textContent ?? field.getAttribute("aria-label");
    const error = field.closest(".field")?.querySelector('[role="alert"]');
    if (!error) mark(field, field.dataset.need || (label ? t("form-enter", { field: label }) : t("form-check")));
  }
  const first = fields[0] ?? root.querySelector<HTMLElement>(control) ?? root.querySelector<HTMLElement>("button:not(:disabled)");
  if (!fields.length && first) mark(first, typeof reason === "string" ? reason : t("form-check"), true);
  if (first) {
    for (let parent = first.parentElement; parent && parent !== root; parent = parent.parentElement) {
      if (parent instanceof HTMLDetailsElement) parent.open = true;
    }
  }
  first?.focus();
  first?.scrollIntoView({ block: "nearest" });
}

export function validate(form: HTMLFormElement, invalid: () => boolean) {
  function check(event: SubmitEvent) {
    if (!invalid()) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    explain(form);
  }
  form.addEventListener("submit", check, true);
  return { destroy: () => form.removeEventListener("submit", check, true) };
}
