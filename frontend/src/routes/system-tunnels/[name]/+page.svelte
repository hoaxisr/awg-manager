<script lang="ts">
	import { page } from '$app/stores';
	import { api } from '$lib/api/client';
	import { goto } from '$app/navigation';
	import { notifications } from '$lib/stores/notifications';
	import type { SystemTunnel, ASCParams } from '$lib/types';
	import { PageContainer } from '$lib/components/layout';
	import { WarpAutopilotBadge } from '$lib/components/tunnels';
	import { ASCEditor } from '$lib/components/asc';
	import { ArrowLeft } from 'lucide-svelte';
	import { Button } from '$lib/components/ui';
	import { formatBytes } from '$lib/utils/format';
	import { m } from '$lib/i18n';

	const name = $page.params.name!;

	let tunnel = $state<SystemTunnel | null>(null);
	let ascParams = $state<ASCParams | null>(null);
	// Интерфейс-сервер (встроенный или перенятый пользователем) попадает в
	// /api/servers/all по тому же предикату, что и на бэкенде. У него сигнатура
	// принадлежит пирам (CONTEXT.md «Сигнатура AWG»), и форма ASC её не задаёт.
	// Слушающий порт признаком сервера НЕ является: у поднятого туннеля-клиента
	// он тоже есть.
	let isServer = $state(false);
	let saving = $state(false);
	let loading = $state(true);
	let error = $state<string | null>(null);

	$effect(() => {
		loadData();
	});

	async function loadData() {
		loading = true;
		error = null;
		try {
			const [t, asc, snap] = await Promise.all([
				api.getSystemTunnel(name),
				api.getASCParams(name),
				// Разовый снимок списка серверов — чтобы знать, чья это сигнатура
				// (см. isServer). Отказ страницу не роняет: без списка считаем
				// туннель клиентским.
				api.getAllServers().catch(() => null),
			]);
			tunnel = t;
			ascParams = asc;
			isServer = (snap?.servers ?? []).some((s) => s.id === name);
		} catch (e) {
			error = e instanceof Error ? e.message : m.system_tunnels_load_failed();
		} finally {
			loading = false;
		}
	}

	async function handleSave() {
		if (!ascParams) return;
		saving = true;
		try {
			await api.setASCParams(name, ascParams);
			notifications.success(m.system_tunnels_obfuscation_saved());
		} catch (e) {
			notifications.error(e instanceof Error ? e.message : m.system_tunnels_save_failed());
		} finally {
			saving = false;
		}
	}
</script>

<svelte:head>
	<title>{tunnel?.description || name} — AWG Manager</title>
</svelte:head>

<PageContainer width="wide">
	<div class="edit-wrapper">
		<div class="sticky-header">
		<div class="header-left">
			<Button variant="ghost" size="sm" onclick={() => goto('/tunnels')} iconBefore={backIcon}>
				{m.common_back()}
			</Button>
			<h1 class="page-title">{tunnel?.description || name}</h1>
			<span class="badge-system">{m.system_tunnels_card_system_badge()}</span>
			<WarpAutopilotBadge autopilot={tunnel?.warpAutopilot} size="sm" />
		</div>
		<Button
			variant="primary"
			size="md"
			onclick={handleSave}
			disabled={!ascParams}
			loading={saving}
		>
			{saving ? m.common_saving() : m.common_save()}
		</Button>
	</div>

	{#if loading}
		<div class="py-12 text-center text-surface-400">{m.tunnels_loading()}</div>
	{:else if error}
		<div class="py-12 text-center text-[var(--color-error)]">{error}</div>
	{:else if tunnel && ascParams}
		<div class="section">
			<h2 class="section-title">{m.system_tunnels_info()}</h2>
			<div class="info-grid">
				<div class="info-item">
					<span class="info-label">{m.system_tunnels_status()}</span>
					<span class="info-value">{tunnel.status === 'up' ? m.tunnels_status_active() : m.tunnels_status_inactive()}</span>
				</div>
				<div class="info-item">
					<span class="info-label">{m.system_tunnels_interface()}</span>
					<span class="info-value font-mono">{tunnel.interfaceName}</span>
				</div>
				<div class="info-item">
					<span class="info-label">MTU</span>
					<span class="info-value">{tunnel.mtu}</span>
				</div>
				{#if tunnel.peer?.endpoint}
					<div class="info-item">
						<span class="info-label">Endpoint</span>
						<span class="info-value font-mono">{tunnel.peer.endpoint}</span>
					</div>
				{/if}
				{#if tunnel.peer?.publicKey}
					<div class="info-item">
						<span class="info-label">Public Key</span>
						<span class="info-value font-mono text-xs">{tunnel.peer.publicKey}</span>
					</div>
				{/if}
				{#if tunnel.peer}
					<div class="info-item">
						<span class="info-label">{m.system_tunnels_traffic()}</span>
						<span class="info-value"
							>RX: {formatBytes(tunnel.peer.rxBytes)} / TX: {formatBytes(tunnel.peer.txBytes)}</span
						>
					</div>
				{/if}
			</div>
		</div>

		<div class="tab-content">
			<!-- У интерфейса-сервера сигнатура принадлежит его пирам (CONTEXT.md
			     «Сигнатура AWG»): правится в редакторе клиента, не здесь. -->
			<ASCEditor bind:params={ascParams} idPrefix="sys-" signatureModes={isServer ? 'none' : 'both'} />
		</div>
	{/if}
	</div>
</PageContainer>

{#snippet backIcon()}
	<ArrowLeft size={14} strokeWidth={2} aria-hidden="true" />
{/snippet}

<style>
	.sticky-header {
		display: flex;
		align-items: center;
		justify-content: space-between;
		position: sticky;
		top: 0;
		z-index: 10;
		background: var(--bg-primary);
		padding: 0.75rem 0;
		margin-bottom: 1rem;
		border-bottom: 1px solid var(--border);
	}

	.header-left {
		display: flex;
		align-items: center;
		gap: 0.75rem;
	}

	.page-title {
		font-size: 1.25rem;
		font-weight: 600;
		margin: 0;
	}

	.badge-system {
		display: inline-flex;
		align-items: center;
		padding: 2px 8px;
		font-size: 0.6875rem;
		font-weight: 500;
		border-radius: 9999px;
		background: rgba(148, 163, 184, 0.15);
		color: var(--text-muted);
	}

	.section {
		background: var(--bg-secondary);
		border: 1px solid var(--border);
		border-radius: 8px;
		padding: 1.25rem;
		margin-bottom: 1rem;
		overflow: visible;
	}

	.section-title {
		font-size: 1rem;
		font-weight: 600;
		margin: 0 0 1rem;
	}

	.info-grid {
		display: grid;
		grid-template-columns: 1fr 1fr;
		gap: 0.75rem;
	}

	.info-item {
		display: flex;
		flex-direction: column;
		gap: 0.25rem;
	}

	.info-label {
		font-size: 0.6875rem;
		text-transform: uppercase;
		color: var(--text-muted);
	}

	.info-value {
		font-size: 0.875rem;
		color: var(--text-primary);
	}

	@media (max-width: 640px) {
		.info-grid {
			grid-template-columns: 1fr;
		}

		.sticky-header {
			flex-direction: column;
			gap: 0.75rem;
			align-items: stretch;
		}

		.header-left {
			flex-wrap: wrap;
		}
	}
</style>
