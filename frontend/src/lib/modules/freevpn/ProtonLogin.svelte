<!-- Аккаунта ProtonVPN нет: что это, гостевой вход с согласием и второй путь — свои файлы. После отказа — через что войти. -->
<script lang="ts">
	import { ApiError } from '$lib/api/core';
	import { m } from '$lib/i18n';
	import { Button, Checkbox, Dropdown } from '$lib/components/ui';
	import type { ScanRoute } from './api';
	import { apiErrorMessage } from './errors';
	import { detour, pathMatters, tunnelRoute } from './proton';
	import { viaOptions } from './scanVia';
	import StateBox from './StateBox.svelte';

	interface Props {
		/** Отказ последнего входа. */
		error: unknown;
		/** Вход в пути. */
		loading: boolean;
		/** Идёт другое действие. */
		busy: boolean;
		/** Через что идут запросы сейчас: имя в ядре, пусто — основное подключение. */
		route: string;
		routes: ScanRoute[];
		onlogin: (via?: string) => void;
		onimport: () => void;
	}

	let { error, loading, busy, route, routes, onlogin, onimport }: Props = $props();

	let agreed = $state(false);
	/** Выбор человека; нет — подсказанный. */
	let picked = $state<string | null>(null);
	/** Каким путём шёл последний вход; нет — сохранённым. */
	let sent = $state<string | null>(null);

	const code = $derived(error instanceof ApiError ? error.code : '');
	const spoofed = $derived(code === 'freevpn.proton_spoofed');
	const tried = $derived(sent ?? route);
	/** Туннель, который подмену не обошёл. */
	const failed = $derived(spoofed ? tunnelRoute(routes, tried) : undefined);
	const via = $derived(picked ?? (spoofed ? detour(routes, tried) || tried : tried));
	const noTunnels = $derived(spoofed && !routes.some((r) => r.kind !== 'wan'));

	function retry(): void {
		// Дело не в пути — тем же и повторить.
		if (!pathMatters(code)) return onlogin(sent ?? undefined);
		sent = via;
		picked = null;
		onlogin(via);
	}
</script>

{#if error}
	<StateBox>
		<div class="text" role="alert">
			<b>{m.m_freevpn_proton_login_failed()}</b>
			<div class="why">
				{failed ? m.m_freevpn_proton_spoofed_tunnel({ name: failed.label }) : spoofed ? m.m_freevpn_proton_spoofed_text() : apiErrorMessage(error)}
			</div>
			{#if noTunnels}<div class="why">{m.m_freevpn_proton_spoofed_no_tunnels()}</div>{/if}
		</div>
		{#if pathMatters(code)}
			<div class="via">
				<Dropdown
					label={m.m_freevpn_proton_login_via()}
					value={via}
					options={viaOptions(routes, via)}
					disabled={busy}
					fullWidth
					onchange={(v) => (picked = v)}
				/>
			</div>
		{/if}
		<Button variant="primary" size="md" {loading} disabled={busy} onclick={retry}>
			{m.common_retry()}
		</Button>
		<Button variant="link" disabled={busy} onclick={onimport}>{m.m_freevpn_proton_import_open()}</Button>
	</StateBox>
{:else}
	<p class="kv-desc">{m.m_freevpn_proton_desc()}</p>
	<StateBox>
		<div class="text">{m.m_freevpn_proton_guest_warning()}</div>
		<Checkbox checked={agreed} label={m.m_freevpn_proton_guest_agree()} disabled={busy} onchange={(v) => (agreed = v)} />
		<Button variant="primary" size="md" {loading} disabled={busy || !agreed} onclick={() => onlogin()}>{m.m_freevpn_proton_login()}</Button>
		<Button variant="link" disabled={busy} onclick={onimport}>{m.m_freevpn_proton_import_open()}</Button>
	</StateBox>
{/if}

<style>
	.text {
		max-width: 620px;
	}
	.why {
		margin-top: 4px;
		text-wrap: balance;
	}
	.via {
		width: 100%;
		max-width: 350px;
		text-align: left;
	}
</style>
