<!-- Кнопка «выбрать файл»: отдаёт содержимое для `fircd` и говорит, если оно не того размера. -->
<script lang="ts">
	import { Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { fileData } from './strategyInput';

	interface Props {
		label: string;
		disabled?: boolean;
		onfile: (name: string, data: string) => void;
	}

	let { label, disabled = false, onfile }: Props = $props();

	let input: HTMLInputElement;
	let bad = $state(false);

	async function chosen() {
		const file = input.files?.[0];
		input.value = '';
		if (!file) return;
		const data = await fileData(file);
		bad = data === null;
		if (data !== null) onfile(file.name, data);
	}
</script>

<Button size="md" {disabled} onclick={() => input.click()}>{label}</Button>
<input bind:this={input} type="file" hidden onchange={chosen} />
{#if bad}<small role="alert">{m.m_firc_file_size()}</small>{/if}

<style>
	small {
		display: block;
		color: var(--color-error);
		font-size: 13px;
	}
</style>
