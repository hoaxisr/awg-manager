<!-- Отборы снимка и значки включённых. Поиск уходит по Enter, очистка поля — сразу. -->
<script lang="ts">
	import { Button, Dropdown, Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { NO_FILTER, type Filter, type Summary } from './api';
	import { routeLabel } from './view';

	interface Props {
		filter: Filter;
		snap: Summary;
		clientName: string;
		onchange: (patch: Partial<Filter>) => void;
	}

	let { filter, snap, clientName, onchange }: Props = $props();

	let search = $derived(filter.q);

	const all = $derived({ value: '', label: m.m_connections_all() });
	const routes = $derived(snap.routes.map((r) => ({ value: r.key, label: routeLabel(r) })));
	/** Состояния из снимка; выбранное остаётся, даже если в новом снимке его нет. */
	const states = $derived([...new Set([...snap.states, ...(filter.state ? [filter.state] : [])])]);
	const chips = $derived(
		(
			[
				['route', routes.find((r) => r.value === filter.route)?.label ?? filter.route],
				['proto', filter.proto.toUpperCase()],
				['state', filter.state],
				['q', filter.q && m.m_connections_chip_search({ text: filter.q })],
				['client', filter.client && clientName],
			] as const
		).filter(([key]) => filter[key] !== ''),
	);

	function submit(e: SubmitEvent) {
		e.preventDefault();
		onchange({ q: search.trim() });
	}
</script>

<div class="filters">
	<form onsubmit={submit}>
		<Input
			type="search"
			label={m.m_connections_search()}
			placeholder={m.m_connections_search_hint()}
			bind:value={search}
			oninput={(v) => v === '' && filter.q !== '' && onchange({ q: '' })}
			fullWidth
		/>
	</form>
	<Dropdown label={m.m_connections_route()} value={filter.route} options={[all, ...routes]} onchange={(route) => onchange({ route })} fullWidth />
	<Dropdown
		label={m.m_connections_proto()}
		value={filter.proto}
		options={[all, ...['tcp', 'udp', 'icmp'].map((p) => ({ value: p, label: p.toUpperCase() }))]}
		onchange={(proto) => onchange({ proto })}
		fullWidth
	/>
	<Dropdown
		label={m.m_connections_state()}
		value={filter.state}
		options={[all, ...states.map((s) => ({ value: s, label: s }))]}
		onchange={(state) => onchange({ state })}
		fullWidth
	/>
</div>
{#if chips.length}
	<div class="kv-actions">
		{#each chips as [key, text] (key)}
			<Button ariaLabel={m.m_connections_chip_remove({ filter: text })} onclick={() => onchange({ [key]: '' })}>{text} ×</Button>
		{/each}
		<Button variant="link" onclick={() => onchange(NO_FILTER)}>{m.m_connections_reset()}</Button>
	</div>
{/if}

<style>
	.filters {
		display: grid;
		grid-template-columns: 2fr repeat(3, minmax(0, 1fr));
		gap: 12px;
		margin-top: 16px;
	}

	@media (max-width: 760px) {
		.filters {
			grid-template-columns: repeat(2, minmax(0, 1fr));
		}

		form {
			grid-column: 1 / -1;
		}
	}
</style>
