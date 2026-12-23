<!-- Переключатель поля формы: Toggle с bind:checked и необязательным onchange. -->
<script lang="ts">
    import Toggle from './Toggle.svelte';

    interface Props {
        checked: boolean;
        onchange?: (checked: boolean) => void;
        disabled?: boolean;
        label?: string;
        hint?: string;
        /** Имя переключателя без видимой подписи. */
        ariaLabel?: string;
        size?: 'sm' | 'md';
    }

    let {
        checked = $bindable(),
        onchange,
        disabled = false,
        label = '',
        hint = '',
        ariaLabel = '',
        size = 'md',
    }: Props = $props();
</script>

<Toggle bind:checked {disabled} {label} {hint} {ariaLabel} {size} spinner="none" onchange={(v) => onchange?.(v)} />
