<!-- Каркас страницы: шапка (fixed) + меню слева + содержимое; без входа — только шапка.
     Состояние мобильного меню и панели по шестерёнке живёт здесь. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { afterNavigate } from '$app/navigation';
	import { navCollapsed } from '$lib/stores/navCollapsed';
	import AppHeader from './AppHeader.svelte';
	import AppSidebar from './AppSidebar.svelte';
	import AppDrawer from './AppDrawer.svelte';

	interface Props {
		authenticated: boolean;
		authDisabled: boolean;
		currentVersion: string;
		isPreRelease: boolean;
		updateAvailable: boolean;
		onLogout: () => void;
		onOpenDonate: () => void;
		children: Snippet;
	}

	let {
		authenticated,
		authDisabled,
		currentVersion,
		isPreRelease,
		updateAvailable,
		onLogout,
		onOpenDonate,
		children,
	}: Props = $props();

	let mobileMenuOpen = $state(false);
	let drawerOpen = $state(false);

	function closeAll() {
		mobileMenuOpen = false;
		drawerOpen = false;
	}
	// Любой переход (логотип, ссылки панели, «назад») закрывает меню и панель.
	afterNavigate(closeAll);
	// Шелл не размонтируется при выходе: без сброса панель откроется после нового входа.
	$effect(() => {
		if (!authenticated) closeAll();
	});
</script>

<AppHeader
	{authenticated}
	{mobileMenuOpen}
	onToggleMobileMenu={() => {
		drawerOpen = false;
		mobileMenuOpen = !mobileMenuOpen;
	}}
	{drawerOpen}
	onOpenDrawer={() => {
		mobileMenuOpen = false;
		drawerOpen = !drawerOpen;
	}}
/>

{#if authenticated}
	<div class="sidebar-slot">
		<AppSidebar
			onOpenMobile={() => {
				drawerOpen = false;
				mobileMenuOpen = true;
			}}
			mobileOpen={mobileMenuOpen}
			onCloseMobile={() => (mobileMenuOpen = false)}
			{updateAvailable}
		/>
	</div>
	<AppDrawer
		open={drawerOpen}
		onClose={() => (drawerOpen = false)}
		{authDisabled}
		{currentVersion}
		{isPreRelease}
		{onLogout}
		onOpenDonate={() => {
			drawerOpen = false;
			onOpenDonate();
		}}
	/>
{/if}

<div class="shell-content" class:with-sidebar={authenticated} class:mini={$navCollapsed}>
	{@render children()}
</div>

<style>
	.sidebar-slot {
		position: fixed;
		top: var(--app-header-height);
		bottom: 0;
		left: 0;
		z-index: var(--z-sticky-secondary);
	}

	.shell-content {
		padding-top: var(--app-header-height);
		transition: margin-left 0.15s;
	}

	.shell-content.with-sidebar {
		margin-left: var(--app-sidebar-width);
	}

	.shell-content.with-sidebar.mini {
		margin-left: var(--app-sidebar-width-mini);
	}

	@media (max-width: 960px) {
		/* Выезжающее меню — поверх оверлеев страницы (слот fixed задаёт свой контекст наложения). */
		.sidebar-slot {
			z-index: var(--z-drawer);
		}

		.shell-content.with-sidebar,
		.shell-content.with-sidebar.mini {
			margin-left: 0;
		}
	}
</style>
