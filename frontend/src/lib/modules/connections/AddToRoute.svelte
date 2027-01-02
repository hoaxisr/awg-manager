<!-- «Добавить в маршрут»: сайт или адрес соединения — в группу FIRC либо в правило Shoes. -->
<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import SaveError from '$lib/components/layout/SaveError.svelte';
	import { Button, Modal } from '$lib/components/ui';
	import RadioRows from '$lib/components/ui/RadioRows.svelte';
	import { m } from '$lib/i18n';
	import { notifications } from '$lib/stores/notifications';
	import type { Row } from './api';
	import { routeTarget, type Engine, type Target, type What } from './routeTarget';
	import { killable } from './view';

	interface Props {
		engine: Engine;
		row: Row;
		onkill: () => void;
		onclose: () => void;
	}

	let { engine, row, onkill, onclose }: Props = $props();

	let kind = $state<'site' | 'address'>(untrack(() => (row.host ? 'site' : 'address')));
	let target = $state.raw<Target | null>(null);
	let where = $state('');
	let error = $state.raw<unknown>(null);
	/** Правило в группе есть, но выключено. */
	let offRule = $state(false);
	let busy = $state(false);

	const whats = $derived([
		...(row.host
			? [{ value: 'site' as const, label: m.m_connections_route_site({ name: row.host }), note: m.m_connections_route_site_note() }]
			: []),
		...(row.public ? [{ value: 'address' as const, label: m.m_connections_route_address({ address: row.dst }) }] : []),
	]);
	const places = $derived(target?.places);
	const whereLabel = $derived(engine === 'firc' ? m.m_connections_route_group() : m.m_connections_route_rule());

	onMount(async () => {
		try {
			target = await routeTarget(engine);
		} catch (e) {
			error = e;
		}
	});

	async function add() {
		busy = true;
		error = null;
		offRule = false;
		const what: What = kind === 'site' ? { site: row.host! } : { address: row.dst };
		const place = places!.find((p) => p.value === where)!;
		try {
			const added = await target!.add(where, what);
			if (added === 'offRule') {
				offRule = true;
				return;
			}
			const words = { what: 'site' in what ? what.site : what.address, where: place.label };
			if (added === 'off') notifications.success(m.m_connections_route_done_off(words), { duration: 15000 });
			else
				notifications.success(m.m_connections_route_done(words), {
					duration: 15000,
					action: killable(row) ? { label: m.m_connections_kill(), onclick: onkill } : undefined,
				});
			onclose();
		} catch (e) {
			error = e;
		} finally {
			busy = false;
		}
	}
</script>

<Modal open title={m.m_connections_route_add()} {onclose}>
	{#if places === null}
		<p class="kv-desc">
			{m.m_connections_route_off()}
			<a class="kv-link" href={`/engine/${engine}`}>{m.nav_item_engine()}</a>
		</p>
	{:else}
		<h4 class="kv-title">{m.m_connections_route_what()}</h4>
		<RadioRows label={m.m_connections_route_what()} rows={whats} value={kind} onchange={(v) => (kind = v)} />
		<h4 class="kv-title">{whereLabel}</h4>
		{#if places?.length}
			<RadioRows label={whereLabel} rows={places} value={where} onchange={(v) => (where = v)} />
		{:else if places}
			<p class="kv-desc">
				{engine === 'firc' ? m.m_connections_route_no_groups() : m.m_connections_route_no_rules()}
				<a class="kv-link" href={`/engine/${engine}`}>{m.nav_item_engine()}</a>
			</p>
		{/if}
	{/if}
	{#if offRule}<div class="field-callout-warn" role="alert">{m.m_connections_route_rule_off()}</div>{/if}
	<SaveError {error} reason={target?.reason(error)} title={places ? m.m_connections_route_failed() : undefined} />

	{#snippet actions()}
		<Button size="md" onclick={onclose}>{m.common_cancel()}</Button>
		{#if places !== null}
			<Button size="md" variant="primary" loading={busy} disabled={!where} onclick={add}>{m.common_add()}</Button>
		{/if}
	{/snippet}
</Modal>

<style>
	h4 {
		margin-bottom: 6px;
	}

	h4:not(:first-child) {
		margin-top: 18px;
	}
</style>
