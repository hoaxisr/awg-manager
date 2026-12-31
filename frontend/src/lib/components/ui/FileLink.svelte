<!-- Выбор файла действием-ссылкой или кнопкой. -->
<script lang="ts">
	import Button from './Button.svelte';
	import type { ButtonSize, ButtonVariant } from './button';

	interface Props {
		label: string;
		accept: string;
		/** По одному вызову на файл. */
		onpick: (file: File) => void;
		multiple?: boolean;
		variant?: ButtonVariant;
		size?: ButtonSize;
		disabled?: boolean;
		testId?: string;
	}

	let { label, accept, onpick, multiple = false, variant = 'link', size = 'sm', disabled = false, testId = 'file-link' }: Props = $props();

	let input = $state<HTMLInputElement>();

	function changed(): void {
		const files = [...(input?.files ?? [])];
		if (files.length === 0) return;
		// Тот же файл ещё раз — снова событие.
		input!.value = '';
		for (const file of files) onpick(file);
	}
</script>

<Button {variant} {size} {disabled} onclick={() => !disabled && input?.click()}>{label}</Button>
<input bind:this={input} data-testid={testId} type="file" {accept} {multiple} {disabled} hidden onchange={changed} />
