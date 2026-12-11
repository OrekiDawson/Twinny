let compositionTarget: Node | null = null;
let finishingTarget: Node | null = null;
let finishTimer = 0;

export function observeInputComposition() {
  function start(event: CompositionEvent) {
    if (event.target instanceof Node) compositionTarget = event.target;
  }

  function finish(event: Event) {
    if (event.target !== compositionTarget) return;
    finishingTarget = compositionTarget;
    compositionTarget = null;
    // Preserve the boundary through any default form submit or dialog cancel
    // associated with the keystroke that just confirmed the candidate.
    window.clearTimeout(finishTimer);
    finishTimer = window.setTimeout(() => { finishingTarget = null; }, 0);
  }

  document.addEventListener("compositionstart", start, true);
  document.addEventListener("compositionend", finish, true);
  document.addEventListener("focusout", finish, true);
  return () => {
    document.removeEventListener("compositionstart", start, true);
    document.removeEventListener("compositionend", finish, true);
    document.removeEventListener("focusout", finish, true);
    window.clearTimeout(finishTimer);
    compositionTarget = null;
    finishingTarget = null;
  };
}

export function isCompositionKey(event: KeyboardEvent) {
  return event.isComposing || event.key === "Process" || event.keyCode === 229
    || (compositionTarget !== null && event.target === compositionTarget)
    || (finishingTarget !== null && event.target === finishingTarget);
}

export function containsComposingInput(element: HTMLElement) {
  return (compositionTarget !== null && element.contains(compositionTarget))
    || (finishingTarget !== null && element.contains(finishingTarget));
}
