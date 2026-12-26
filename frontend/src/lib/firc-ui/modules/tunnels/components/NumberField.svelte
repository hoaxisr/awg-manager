<script lang="ts">
  type Props = {
    value: number | undefined;
    label: string;
    min: number;
    max: number;
    placeholder?: string;
    optional?: boolean;
    onfocus?: () => void;
    onblur?: () => void;
  };

  let {
    value = $bindable(),
    label,
    min,
    max,
    placeholder,
    optional = false,
    onfocus,
    onblur,
  }: Props = $props();

  let input: HTMLInputElement | undefined = $state();
  let unreadable = $state(false);
  const want = $derived(value == null ? "" : String(value));
  const bad = $derived(
    unreadable || (value != null && (!Number.isInteger(value) || value < min || value > max)),
  );

  $effect(() => {
    const text = want;
    unreadable = false;
    if (input && input.value !== text) input.value = text;
  });

  function onInput(e: Event) {
    const el = e.currentTarget as HTMLInputElement;
    const raw = el.value.trim();
    unreadable = (el.validity?.badInput ?? false) || (raw === "" && !optional);
    if (unreadable) return;
    value = raw === "" ? undefined : Number(raw);
  }

  function onBlur() {
    if (input && unreadable) {
      unreadable = false;
      input.value = want;
    }
    onblur?.();
  }
</script>

<input
  type="number"
  {min}
  {max}
  {placeholder}
  aria-label={label}
  class:invalid={bad}
  aria-invalid={bad}
  bind:this={input}
  oninput={onInput}
  {onfocus}
  onblur={onBlur}
/>
