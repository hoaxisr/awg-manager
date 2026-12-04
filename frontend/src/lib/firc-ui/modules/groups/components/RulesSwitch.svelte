<script lang="ts">
  import type { RulesEnableState } from "../rules-toggle";

  type Props = {
    state: RulesEnableState;
    label: string;
    onclick: () => void;
  };

  let { state, label, onclick }: Props = $props();
</script>

<button
  type="button"
  role="checkbox"
  class="rules-switch"
  data-state={state}
  aria-checked={state === "on" ? "true" : state === "mixed" ? "mixed" : "false"}
  aria-label={label}
  disabled={state === "none"}
  {onclick}
>
  <span class="thumb"></span>
</button>

<style>
  .rules-switch {
    position: relative;
    display: inline-flex;
    align-items: center;
    flex-shrink: 0;
    width: 32px;
    height: 18px;
    min-height: 18px;
    padding: 0 2px;
    border: none;
    border-radius: 9999px;
    cursor: pointer;
    background-color: var(--red);
    transition: background-color 0.2s ease;
  }

  .rules-switch:hover {
    outline: 1px solid var(--bg-light-extra);
  }

  .rules-switch:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }

  .rules-switch:disabled {
    cursor: not-allowed;
    opacity: 0.5;
    background-color: var(--bg-light-extra);
  }

  .rules-switch[data-state="on"] {
    background-color: var(--green);
  }

  .rules-switch[data-state="mixed"] {
    background-color: var(--orange);
  }

  .thumb {
    display: block;
    width: 14px;
    height: 14px;
    border-radius: 9999px;
    background-color: var(--text);
    pointer-events: none;
    transition: transform 0.2s ease;
  }

  .rules-switch[data-state="mixed"] .thumb {
    transform: translateX(7px);
  }

  .rules-switch[data-state="on"] .thumb {
    transform: translateX(14px);
  }
</style>
