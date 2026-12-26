<!-- Боковое меню разделов (стиль веб-интерфейса роутера): разделы ядра и компонентов, сворачивается до иконок;
     на узком экране выезжает поверх страницы. -->
<script lang="ts">
	import { page } from '$app/stores';
	import { locale, m } from '$lib/i18n';
	import { NdwIcon } from '$lib/components/ui';
	import { modules } from '$lib/stores/modules';
	import { navCollapsed } from '$lib/stores/navCollapsed';
	import { NAV_SECTIONS, activeNavItem, buildMenu } from './navMenu';

	interface Props {
		mobileOpen: boolean;
		onCloseMobile: () => void;
	}

	let { mobileOpen, onCloseMobile }: Props = $props();

	const sections = $derived(buildMenu(NAV_SECTIONS, $modules.data ?? [], locale.current));
	const active = $derived(activeNavItem(sections, $page.url));
	// На телефоне меню всегда полное: свёрнутый вид — только для широкого экрана.
	const mini = $derived($navCollapsed && !mobileOpen);

	function onKeydown(e: KeyboardEvent) {
		if (mobileOpen && e.key === 'Escape') onCloseMobile();
	}
</script>

<svelte:window onkeydown={onKeydown} />

{#if mobileOpen}
	<button class="shade" type="button" aria-label={m.nav_hide_menu()} onclick={onCloseMobile}></button>
{/if}

<nav class="sidebar" class:mini class:mobile-open={mobileOpen} aria-label={m.header_nav_aria()}>
	<div class="sections">
		{#each sections as section (section.id)}
			{#if mini}
				<a class="sec sec-link" href={section.items[0].href} title={section.label()} aria-label={section.label()}>
					<NdwIcon name={section.icon} />
				</a>
			{:else}
				<div class="sec">
					<NdwIcon name={section.icon} />
					<span>{section.label()}</span>
				</div>
				{#each section.items as item}
					<a
						class="item"
						href={item.href}
						aria-current={item === active ? 'page' : undefined}
						onclick={() => mobileOpen && onCloseMobile()}
					>
						{item.label()}
					</a>
				{/each}
			{/if}
		{/each}
	</div>

	<button class="hide" type="button" onclick={() => navCollapsed.set(!$navCollapsed)}>
		{#if mini}
			<span aria-hidden="true">→</span><span class="sr-only">{m.nav_show_menu()}</span>
		{:else}
			<span aria-hidden="true">←</span> {m.nav_hide_menu()}
		{/if}
	</button>
</nav>

<style>
	.sidebar {
		display: flex;
		flex-direction: column;
		width: var(--app-sidebar-width);
		height: 100%;
		background: var(--color-bg-tertiary);
		border-right: 1px solid var(--color-border);
		overflow-y: auto;
		scrollbar-width: thin;
		transition: width 0.15s;
	}

	.sidebar.mini {
		width: var(--app-sidebar-width-mini);
	}

	.sections {
		flex: 1;
	}

	.sec {
		display: flex;
		align-items: center;
		gap: 12px;
		padding: 20px 24px 8px;
		color: var(--color-accent);
		font-size: 12px;
		font-weight: 500;
		text-transform: uppercase;
		white-space: nowrap;
	}

	.sec-link {
		padding: 16px 20px;
		text-decoration: none;
	}

	.sec-link:hover {
		background: var(--color-bg-hover);
	}

	.item {
		display: flex;
		align-items: center;
		gap: 8px;
		padding: 8px 24px;
		font-size: 14px;
		color: var(--color-text-primary);
		text-decoration: none;
		white-space: nowrap;
	}

	.item:hover,
	.item[aria-current='page'] {
		background: var(--color-bg-hover);
	}

	.hide {
		position: sticky;
		bottom: 0;
		padding: 18px 24px;
		border: none;
		border-top: 1px solid var(--color-border);
		background: var(--color-bg-tertiary);
		color: var(--color-accent);
		font: inherit;
		font-size: 16px;
		font-weight: 500;
		text-align: left;
		white-space: nowrap;
		cursor: pointer;
	}

	.shade {
		display: none;
	}

	@media (max-width: 960px) {
		.sidebar {
			display: none;
		}

		.sidebar.mobile-open {
			display: flex;
			position: fixed;
			top: var(--app-header-height);
			bottom: 0;
			left: 0;
			z-index: var(--z-drawer);
		}

		.sidebar.mobile-open .hide {
			display: none;
		}

		.shade {
			display: block;
			position: fixed;
			inset: var(--app-header-height) 0 0 0;
			z-index: var(--z-drawer-backdrop);
			border: none;
			background: rgba(0, 0, 0, 0.25);
		}
	}
</style>
