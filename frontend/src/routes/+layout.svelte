<!-- Оболочка: один вход ядра на всё (panel.md B15), один поток событий, шапка, меню, тосты. -->
<script lang="ts">
	import { onMount, type Snippet } from 'svelte';
	import { page } from '$app/state';
	import { onStream, startEvents } from '$lib/api/events';
	import { AppShell, DonateModal, LinkLost, Login } from '$lib/components/layout/shell';
	import { locale, m } from '$lib/i18n';
	import PageGate from '$lib/shell/PageGate.svelte';
	import { coreAuth } from '$lib/stores/coreAuth';
	import { openDonateModal } from '$lib/stores/donateModal';
	import { notifications } from '$lib/stores/notifications';
	import { serviceLetterIcons } from '$lib/stores/serviceLetterIcons';
	import { theme } from '$lib/stores/theme';
	import '../app.css';

	let { children }: { children: Snippet } = $props();

	/** Подтверждение адреса панели: открыто без входа и без меню. */
	const bare = $derived(page.url.pathname === '/listen/confirm');

	let version = $state('');
	const isPreRelease = $derived(/[-~](rc|beta|alpha|dev)/.test(version));

	// <html lang> следует за языком интерфейса: от него зависят переносы,
	// озвучка скринридером и выбор шрифта/перевода в браузере.
	$effect(() => {
		document.documentElement.lang = locale.current;
	});

	onMount(() => {
		theme.init();
		serviceLetterIcons.init();
		const offVersion = onStream('connected', (data) => (version = (data as { version: string }).version));
		const stopEvents = startEvents();
		return () => {
			stopEvents();
			offVersion();
		};
	});
</script>

<AppShell authenticated={!bare && $coreAuth.authenticated} currentVersion={version} {isPreRelease} onOpenDonate={openDonateModal}>
	<!-- Соглашение читают до входа: на него ведёт форма. -->
	<Login open={bare || page.url.pathname === '/terms'}>
		<LinkLost />
		<main class="main">
			<PageGate>{@render children()}</PageGate>
		</main>
	</Login>

	<div class="toast-container">
		{#if $notifications.length > 1}
			<button class="toast-dismiss-all" onclick={() => notifications.clearAll()}>
				{m.app_toast_dismiss_all({ count: $notifications.length })}
			</button>
		{/if}
		{#each $notifications as notification (notification.id)}
			<div class="toast toast-{notification.type}">
				<div class="toast-body">
					<button
						type="button"
						class="toast-message"
						onclick={() => notifications.remove(notification.id)}
						aria-label={m.app_toast_dismiss_aria()}
					>{notification.message}</button>
					{#if notification.details}
						<details class="toast-details">
							<summary>{m.failure_details()}</summary>
							{notification.details}
						</details>
					{/if}
				</div>
				{#if notification.action}
					{@const action = notification.action}
					{#if 'href' in action}
						<a class="toast-action" href={action.href} onclick={() => notifications.remove(notification.id)}>{action.label}</a>
					{:else}
						<button
							type="button"
							class="toast-action"
							onclick={() => {
								notifications.remove(notification.id);
								action.onclick();
							}}
						>{action.label}</button>
					{/if}
				{/if}
			</div>
		{/each}
	</div>
</AppShell>

<DonateModal />

<style>
	.main {
		flex: 1;
		width: 100%;
		display: flex;
		flex-direction: column;
	}
</style>
