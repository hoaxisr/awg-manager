<!-- Выбор файла действием-ссылкой. -->
<script lang="ts">
	import Button from './Button.svelte';

	interface Props {
		label: string;
		accept: string;
		onpick: (file: File) => void;
	}

	let { label, accept, onpick }: Props = $props();

	let input = $state<HTMLInputElement>();

	function changed(): void {
		const file = input?.files?.[0];
		if (!file) return;
		// Тот же файл ещё раз — снова событие.
		input!.value = '';
		onpick(file);
	}
</script>

<Button variant="link" onclick={() => input?.click()}>{label}</Button>
<input bind:this={input} data-testid="file-link" type="file" {accept} hidden onchange={changed} />
