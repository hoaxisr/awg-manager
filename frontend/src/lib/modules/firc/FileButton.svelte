<!-- Выбор файла: отдаёт содержимое для `fircd` и говорит, если оно не того размера. -->
<script lang="ts">
	import FileLink from '$lib/components/ui/FileLink.svelte';
	import { m } from '$lib/i18n';
	import { fileData } from './strategyInput';

	let { label, onfile }: { label: string; onfile: (name: string, data: string) => void } = $props();

	let bad = $state(false);

	async function chosen(file: File) {
		const data = await fileData(file);
		bad = data === null;
		if (data !== null) onfile(file.name, data);
	}
</script>

<FileLink {label} accept="" onpick={chosen} />
{#if bad}<small role="alert">{m.m_firc_file_size()}</small>{/if}

<style>
	small {
		display: block;
		color: var(--color-error);
		font-size: 13px;
	}
</style>
