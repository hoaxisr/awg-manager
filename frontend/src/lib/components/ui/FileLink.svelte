<!-- Выбор файла действием-ссылкой или кнопкой. -->
<script lang="ts">
	import Button from './Button.svelte';
	import type { ButtonSize, ButtonVariant } from './button';

	interface Props {
		label: string;
		accept: string;
		onpick: (file: File) => void;
		variant?: ButtonVariant;
		size?: ButtonSize;
		disabled?: boolean;
		testId?: string;
	}

	let { label, accept, onpick, variant = 'link', size = 'sm', disabled = false, testId = 'file-link' }: Props = $props();

	let input = $state<HTMLInputElement>();

	function changed(): void {
		const file = input?.files?.[0];
		if (!file) return;
		// Тот же файл ещё раз — снова событие.
		input!.value = '';
		onpick(file);
	}
</script>

<Button {variant} {size} {disabled} onclick={() => !disabled && input?.click()}>{label}</Button>
<input bind:this={input} data-testid={testId} type="file" {accept} {disabled} hidden onchange={changed} />
