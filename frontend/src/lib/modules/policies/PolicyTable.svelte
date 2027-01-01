<!-- Таблица политик: название, устройства, выходы по порядку. -->
<script lang="ts">
	import { goto } from '$app/navigation';
	import { Badge, RowMenu, RowMenuItem } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { Policy, State } from './types';
	import { count, engines, exitTitle } from './words';

	let { state, ondelete }: { state: State; ondelete: (policy: Policy) => void } = $props();

	const rows = $derived(
		state.policies.map((p) => {
			const held = p.exits.filter((e) => e.held).map((e) => exitTitle(state, e.interface));
			const chain = p.exits.filter((e) => !e.held).map((e) => exitTitle(state, e.interface)).join(' → ');
			const href = `/policies/${encodeURIComponent(p.name)}`;
			return { p, href, held, chain, rules: engines(state, p.name) };
		}),
	);
</script>

<table class="kv-table policies">
	<thead>
		<tr>
			<th>{m.m_policies_col_policy()}</th>
			<th>{m.m_policies_col_devices()}</th>
			<th>{m.m_policies_col_exits()}</th>
			<th class="kv-act"><span class="sr-only">{m.m_policies_col_actions()}</span></th>
		</tr>
	</thead>
	<tbody>
		{#each rows as { p, href, held, chain, rules } (p.name)}
			<tr>
				<td class="name">
					<a {href}>{p.title}</a>
					{#if held.length}<Badge variant="warning">{m.m_policies_held_count({ count: held.length })}</Badge>{/if}
					{#if rules}<Badge variant="info">{m.m_policies_in_rules({ engines: rules })}</Badge>{/if}
					{#if !p.standard}<Badge>{m.m_policies_foreign()}</Badge>{/if}
					<small class="kv-note">{p.standard ? p.name : m.m_policies_readonly()}</small>
				</td>
				<td class="devices">{count(p.devices.length)}</td>
				<td class="exits">
					{chain || (held.length ? '' : m.m_policies_no_exits())}
					{#if held.length}<small class="kv-note">{m.m_policies_returns({ count: held.length, names: held.join(', ') })}</small>{/if}
				</td>
				<td class="kv-act">
					{#if p.standard}
						<RowMenu ariaLabel={m.m_policies_menu({ name: p.title })}>
							{#snippet menu(close)}
								<RowMenuItem {close} onclick={() => void goto(href)}>{m.m_policies_open_item()}</RowMenuItem>
								<RowMenuItem {close} danger onclick={() => ondelete(p)}>{m.common_delete()}</RowMenuItem>
							{/snippet}
						</RowMenu>
					{/if}
				</td>
			</tr>
		{/each}
	</tbody>
</table>

<style>
	.name,
	.exits {
		overflow-wrap: anywhere;
	}

	.name :global(.badge) {
		margin-left: 6px;
	}

	@media (max-width: 760px) {
		.policies tbody tr {
			grid-template-columns: minmax(0, 1fr) auto;
			grid-template-areas: 'name act' 'devices devices' 'exits exits';
		}

		.name {
			grid-area: name;
		}

		.devices {
			grid-area: devices;
		}

		.exits {
			grid-area: exits;
		}

		.policies .kv-act {
			grid-area: act;
			align-self: start;
		}
	}
</style>
