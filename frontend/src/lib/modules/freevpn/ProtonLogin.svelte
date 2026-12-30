<!-- Аккаунта ProtonVPN нет: что это, гостевой вход с согласием и второй путь — свои файлы. После отказа — через что войти. -->
<script lang="ts">
	import { ApiError } from '$lib/api/core';
	import { m } from '$lib/i18n';
	import { Button, Checkbox, Dropdown } from '$lib/components/ui';
	import type { ScanRoute } from './api';
	import { apiErrorMessage } from './errors';
	import { detour, pathMatters } from './proton';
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

	const code = $derived(error instanceof ApiError ? error.code : '');
	const spoofed = $derived(code === 'freevpn.proton_spoofed');
	const via = $derived(picked ?? (spoofed ? detour(routes) || route : route));
	const noTunnels = $derived(spoofed && !routes.some((r) => r.kind !== 'wan'));
</script>

{#if error}
	<StateBox>
		<div class="text" role="alert">
			<b>{m.m_freevpn_proton_login_failed()}</b>
			<div class="why">{spoofed ? m.m_freevpn_proton_spoofed_text() : apiErrorMessage(error)}</div>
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
		<Button variant="primary" size="md" {loading} disabled={busy} onclick={() => onlogin(pathMatters(code) ? via : undefined)}>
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
