<script lang="ts">
	import { m } from '$lib/i18n';
	import { onMount, onDestroy } from 'svelte';
	import { api } from '$lib/api/client';
	import { notifications } from '$lib/stores/notifications';
	import { PageContainer, LoadingSpinner } from '$lib/components/layout';
	import { Button } from '$lib/components/ui';
	import { TerminalInstall, TerminalView, TerminalCredentialsBar } from '$lib/components/terminal';
	import type { TerminalStatus } from '$lib/types';
	import { errorMessage } from '$lib/utils/errorMessage';
	import { usageLevel } from '$lib/stores/settings';
	import {
		loadTerminalAutoLogin,
		type TerminalAutoLogin,
	} from '$lib/utils/terminalCredentials';

	type PageState = 'loading' | 'not-installed' | 'starting' | 'active' | 'session-busy' | 'error';

	let pageState: PageState = $state('loading');
	let installing = $state(false);
	// Текст ошибки установки; пустое message подменяется при отрисовке (язык может смениться).
	let installError = $state<{ message: string } | null>(null);
	let autoLogin = $state<Pick<TerminalAutoLogin, 'login' | 'password'> | null>(null);

	onMount(async () => {
		autoLogin = loadTerminalAutoLogin();
		await checkStatus();
	});

	onDestroy(() => {
		if (pageState === 'active') {
			api.terminalStop().catch(() => {});
		}
	});

	async function checkStatus() {
		try {
			const status: TerminalStatus = await api.terminalStatus();
			if (!status.installed) {
				pageState = 'not-installed';
			} else if (status.sessionActive) {
				pageState = 'session-busy';
			} else {
				await startTerminal();
			}
		} catch {
			pageState = 'error';
		}
	}

	async function handleInstall() {
		installing = true;
		installError = null;
		try {
			await api.terminalInstall();
			notifications.success(m.terminal_ttyd_installed());
			await startTerminal();
		} catch (e) {
			installError = { message: errorMessage(e, '') };
		} finally {
			installing = false;
		}
	}

	async function startTerminal() {
		pageState = 'starting';
		try {
			await api.terminalStart();
			pageState = 'active';
		} catch (e) {
			notifications.error(m.terminal_start_failed({ error: errorMessage(e, '') }));
			pageState = 'error';
		}
	}

	function handleTerminalClose() {
		api.terminalStop().catch(() => {});
	}

	async function handleTerminalReconnect() {
		await api.terminalStart();
	}

	function handleTerminalError(msg: string) {
		notifications.error(msg);
		pageState = 'error';
	}
</script>

<svelte:head>
	<title>{m.terminal_page_title()}</title>
</svelte:head>

{#if pageState === 'loading' || pageState === 'starting'}
	<PageContainer>
		<div class="terminal-loading">
			<LoadingSpinner size="md" message={pageState === 'loading' ? m.terminal_page_checking() : m.terminal_page_starting()} />
		</div>
	</PageContainer>
{:else if pageState === 'not-installed'}
	<PageContainer>
		<TerminalInstall
				{installing}
				error={installError ? installError.message || m.terminal_unknown_error() : null}
				oninstall={handleInstall}
			/>
	</PageContainer>
{:else if pageState === 'session-busy'}
	<PageContainer>
		<div class="terminal-loading">
			<p>{m.terminal_page_busy()}</p>
			<Button variant="primary" size="md" onclick={checkStatus}>{m.common_retry()}</Button>
		</div>
	</PageContainer>
{:else if pageState === 'active'}
	<div class="terminal-page">
		<div class="terminal-stack">
			{#if $usageLevel === 'expert'}
				<TerminalCredentialsBar onchange={(v) => (autoLogin = v)} />
			{/if}
			<TerminalView
				{autoLogin}
				compact={false}
				onclose={handleTerminalClose}
				onerror={handleTerminalError}
				onbusy={() => (pageState = 'session-busy')}
				onreconnect={handleTerminalReconnect}
			/>
		</div>
	</div>
{:else}
	<PageContainer>
		<div class="terminal-loading">
			<p>{m.terminal_page_error()}</p>
			<Button variant="primary" size="md" onclick={checkStatus}>{m.common_retry()}</Button>
		</div>
	</PageContainer>
{/if}

<style>
	.terminal-page {
		height: calc(100vh - var(--header-height, 56px));
		padding: 0.75rem;
		box-sizing: border-box;
	}
	.terminal-stack {
		display: flex;
		flex-direction: column;
		gap: 0.75rem;
		height: 100%;
		min-height: 0;
	}
	.terminal-stack :global(.mac-window) {
		flex: 1;
		min-height: 0;
	}
	.terminal-loading {
		display: flex;
		flex-direction: column;
		gap: 0.75rem;
		text-align: center;
		align-items: center;
		justify-content: center;
		height: 60vh;
	}
</style>
