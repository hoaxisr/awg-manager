<script lang="ts">
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { Button, Dropdown, RadioGroup } from '$lib/components/ui';
	import type { DropdownOption } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { systemInfo } from '$lib/stores/system';
	import type { ProtonServer, WarpApplyRequest, WarpTargetMode } from '$lib/types/warpscout';
	import { backendUnavailable } from '$lib/utils/backendAvailability';
	import { notifyActionFailure } from '$lib/utils/failure';
	import type { FreeVpnState } from '../freeVpnState.svelte';
	import WarpWatchToggle from '../WarpWatchToggle.svelte';
	import { modeLabel, protonCert } from '../warpscoutUi';

	interface Props {
		st: FreeVpnState;
	}

	let { st }: Props = $props();

	const create = $derived(st.protonCreate);
	const servers = $derived(st.ws?.proton?.servers ?? []);
	// Туннель на ключе Proton, если уже создан: сервер меняется в нём.
	const tunnel = $derived(st.targets.find((t) => t.isProton) ?? null);

	const kernelOff = $derived(backendUnavailable('kernel', $systemInfo.data));
	const nativeOff = $derived(backendUnavailable('nativewg', $systemInfo.data));
	const mode = $derived<WarpTargetMode>(create.mode ?? (nativeOff && !kernelOff ? 'kernel' : 'native'));
	const modeOff = $derived(mode === 'kernel' ? kernelOff : nativeOff);
	const modeOptions = $derived<{ value: WarpTargetMode; label: string; disabled?: boolean }[]>([
		{ value: 'native', label: modeLabel('native'), disabled: !!nativeOff },
		{ value: 'kernel', label: modeLabel('kernel'), disabled: !!kernelOff },
	]);

	// Каскад через WARP — только Native: внешний туннель WARP верхнего уровня.
	const viaOptions = $derived<DropdownOption[]>([
		{ value: '', label: m.proton_via_none() },
		...st.targets
			.filter((t) => t.isWarp && !t.protected && !t.viaIface && t.mode !== 'kernel')
			.map((t) => ({ value: `${t.mode}:${t.id}`, label: t.name })),
	]);

	// Выбранный туннель WARP могли удалить, пока была открыта другая вкладка.
	const viaKey = $derived(viaOptions.some((o) => o.value === create.via) ? create.via : '');

	/** Почему сервер сейчас не выбрать; пусто — можно. */
	const blocked = $derived(
		protonCert(st.ws?.proton)?.expired
			? m.proton_servers_expired()
			: !tunnel && modeOff
				? m.tunnel_edit_kind_unavailable({ name: modeLabel(mode), reason: modeOff })
				: '',
	);

	async function apply(srv: ProtonServer): Promise<void> {
		let req: WarpApplyRequest;
		if (tunnel) {
			req = { action: 'swap', provider: 'proton', endpoint: srv.endpoint, mode: tunnel.mode, targetId: tunnel.id, enableAutopilot: false };
		} else {
			const ix = viaKey.indexOf(':');
			const via = mode === 'native' && ix > 0 ? { viaMode: viaKey.slice(0, ix) as WarpTargetMode, viaId: viaKey.slice(ix + 1) } : {};
			req = { action: 'create', provider: 'proton', endpoint: srv.endpoint, mode, enableAutopilot: create.watch, ...via };
		}
		const res = await st.runProton(
			() => api.warpscoutApply(req),
			req.action === 'swap' ? m.freevpn_fail_proton_switch : m.freevpn_fail_create,
		);
		if (!res.ok) {
			// Плашка отказа — в разделе аккаунта, а нажатая строка может быть далеко под ним.
			if (st.protonFailed) notifyActionFailure(st.protonFailed.title(), st.protonFailed.error);
			return;
		}
		notifications.success(req.action === 'create' ? m.proton_created() : m.proton_switched());
		if (req.enableAutopilot && !res.value.profileId) {
			notifications.warning(m.freevpn_watch_not_enabled({ name: res.value.tunnel?.name || 'ProtonVPN' }));
		}
	}
</script>

<section class="kv-section">
	<h2 class="kv-title">{m.freevpn_proton_servers_title()}</h2>
	<p class="kv-desc">{m.freevpn_proton_servers_desc()}</p>

	{#if st.targetsUnknown}
		<!-- Есть ли уже туннель, неизвестно: второй заводить нельзя. -->
		<p class="kv-muted">{st.targetsPending ? m.common_loading() : m.proton_servers_unknown()}</p>
	{:else if tunnel}
		<p class="kv-muted">{m.proton_tunnel_exists({ name: tunnel.name, endpoint: tunnel.endpoint || '—' })}</p>
	{:else}
		{#if mode === 'native'}
			<div class="via">
				<Dropdown
					label={m.proton_create_via()}
					help={m.proton_via_hint()}
					value={viaKey}
					options={viaOptions}
					fullWidth
					onchange={(v) => (create.via = v)}
				/>
			</div>
		{/if}
		<WarpWatchToggle {st} proton checked={create.watch} cascade={mode === 'native' && !!viaKey} onchange={(v) => (create.watch = v)} />
		<details class="kv-more">
			<summary>{m.tunnel_edit_advanced()}</summary>
			<RadioGroup
				label={m.proton_create_mode()}
				name="proton-create-mode"
				value={mode}
				options={modeOptions}
				onchange={(v) => (create.mode = v)}
			/>
			{#if kernelOff}
				<p class="kv-muted">{m.tunnel_edit_kind_unavailable({ name: modeLabel('kernel'), reason: kernelOff })}</p>
			{/if}
			{#if nativeOff}
				<p class="kv-muted">{m.tunnel_edit_kind_unavailable({ name: modeLabel('native'), reason: nativeOff })}</p>
			{/if}
		</details>
	{/if}

	{#if servers.length > 0 && blocked}<p class="field-callout-warn blocked">{blocked}</p>{/if}
	{#if servers.length === 0}
		<div class="kv-plate">{m.proton_servers_empty()}</div>
	{:else}
		<div class="proton-table-wrap">
			<table class="kv-table" aria-label={m.freevpn_proton_servers_title()}>
				<thead>
					<tr>
						<th>{m.proton_col_server()}</th>
						<th>{m.proton_col_country()}</th>
						<th>{m.proton_col_load()}</th>
						<th>{m.proton_col_ping()}</th>
						<th class="col-act"></th>
					</tr>
				</thead>
				<tbody>
					{#each servers as srv (srv.endpoint)}
						{@const current = tunnel?.endpoint === srv.endpoint}
						<tr class:current>
							<td class="col-srv">
								<div>{srv.name}</div>
								<div class="sub">{srv.endpoint}</div>
							</td>
							<td class="col-geo">{srv.country}{srv.city ? ` · ${srv.city}` : ''}</td>
							<td class="col-load"><span class="phone-label">{m.proton_col_load()}</span> {srv.load ? `${srv.load}%` : '—'}</td>
							<td class="col-ping"><span class="phone-label">{m.proton_col_ping()}</span> {srv.pingMs ? m.warpscout_ms({ ms: srv.pingMs }) : '—'}</td>
							<td class="col-act">
								<Button size="sm" variant={current ? 'ghost' : 'secondary'} disabled={st.protonBusy || st.targetsUnknown || current || !!blocked} onclick={() => apply(srv)}>
									{current ? m.proton_current() : tunnel ? m.proton_switch() : m.proton_create()}
								</Button>
							</td>
						</tr>
					{/each}
				</tbody>
			</table>
		</div>
	{/if}
</section>

<style>
	.via {
		max-width: 350px;
		margin: 12px 0;
	}
	.kv-more {
		margin-bottom: 16px;
	}
	.proton-table-wrap {
		max-height: 24rem;
		overflow: auto;
	}
	th {
		position: sticky;
		top: 0;
		z-index: 1;
	}
	.sub {
		font-family: var(--font-mono);
		font-size: 12px;
		color: var(--color-text-muted);
	}
	/* Размер — как у плашек отказа (SaveError). */
	.blocked {
		margin-top: 8px;
		font-size: 13px;
	}
	.phone-label {
		display: none;
	}
	.col-load,
	.col-ping,
	.col-act {
		white-space: nowrap;
	}
	.col-act {
		width: 1%;
		text-align: right;
	}
	tr.current {
		background: color-mix(in srgb, var(--color-accent) 8%, transparent);
	}

	/* Телефон: сервер, страна, нагрузка с пингом — столбцом, справа действие. */
	@media (max-width: 760px) {
		.proton-table-wrap {
			max-height: none;
			overflow: visible;
		}
		/* Шапки таблицы на телефоне нет: что за число, говорит подпись. */
		.phone-label {
			display: inline;
		}
		tbody tr {
			grid-template-columns: auto minmax(0, 1fr) auto;
			grid-template-areas:
				'srv srv act'
				'geo geo act'
				'load ping act';
		}
		.col-srv {
			grid-area: srv;
			overflow-wrap: anywhere;
		}
		.col-geo {
			grid-area: geo;
			font-size: 12px;
			color: var(--color-text-muted);
		}
		.col-load {
			grid-area: load;
			font-size: 12px;
			color: var(--color-text-muted);
		}
		.col-ping {
			grid-area: ping;
			font-size: 12px;
			color: var(--color-text-muted);
		}
		.col-act {
			grid-area: act;
			width: auto;
		}
	}
</style>
