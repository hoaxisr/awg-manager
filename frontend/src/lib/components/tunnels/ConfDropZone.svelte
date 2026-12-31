<!-- Содержимое, на которое можно бросить файл `.conf`: откроется создание туннеля с ним. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { goto } from '$app/navigation';
	import { DropZone } from '$lib/components/ui';
	import { handOver, readConfFile } from '$lib/utils/confFile';
	import { m } from '$lib/i18n';

	let { children }: { children: Snippet } = $props();

	async function take(file: File): Promise<void> {
		const conf = await readConfFile(file);
		if (!conf) return;
		handOver(conf);
		void goto('/tunnels/new');
	}
</script>

<DropZone title={m.tunnels_drop_title()} hint={m.tunnels_drop_hint()} ondropfile={(file) => void take(file)}>
	{@render children()}
</DropZone>
