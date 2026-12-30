<!-- Подключение роутера, через которое идут поиск сервера или запросы. -->
<script lang="ts">
	import { untrack } from 'svelte';
	import { m } from '$lib/i18n';
	import { Dropdown } from '$lib/components/ui';
	import DraftDrawer from './DraftDrawer.svelte';
	import type { ScanRoute } from './api';
	import { viaOptions } from './scanVia';

	interface Props {
		open: boolean;
		title: string;
		desc: string;
		/** Пояснение, когда выбран WARP. */
		warpNote?: string;
		/** Имя в ядре; пусто — основное подключение. */
		value: string;
		routes: ScanRoute[];
		saving: boolean;
		onsave: (value: string) => void;
		onclose: () => void;
	}

	let { open, title, desc, warpNote = '', value, routes, saving, onsave, onclose }: Props = $props();

	// Правится копия, снятая при открытии: перечитывание настроек выбор не затирает.
	let initial = $state('');
	let draft = $state('');

	const shown = $derived(open);
	$effect.pre(() => {
		if (!shown) return;
		untrack(() => {
			initial = draft = value;
		});
	});

	const warp = $derived(routes.some((r) => r.name === draft && r.kind === 'warp'));
</script>

<DraftDrawer {open} {title} dirty={draft !== initial} {saving} onsave={() => onsave(draft)} {onclose}>
	<p class="kv-muted">{desc}</p>
	<Dropdown label={m.m_freevpn_group_connection()} value={draft} options={viaOptions(routes, draft)} disabled={saving} fullWidth onchange={(v) => (draft = v)} />
	{#if warp && warpNote}
		<p class="kv-muted">{warpNote}</p>
	{/if}
</DraftDrawer>
