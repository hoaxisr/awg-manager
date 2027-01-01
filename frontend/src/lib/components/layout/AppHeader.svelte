<!-- Шапка (стиль веб-интерфейса роутера): слева гамбургер (узкий экран) и надпись,
     справа уведомления и шестерёнка панели. -->
<script lang="ts">
	import { IconButton, NdwIcon } from '$lib/components/ui';
	import NotificationCenter from './NotificationCenter.svelte';
	import SaveStatus from './SaveStatus.svelte';
	import UpdateIndicator from './UpdateIndicator.svelte';
	import { m } from '$lib/i18n';

	interface Props {
		authenticated: boolean;
		onToggleMobileMenu: () => void;
		mobileMenuOpen: boolean;
		onOpenDrawer: () => void;
		drawerOpen: boolean;
	}

	let { authenticated, onToggleMobileMenu, mobileMenuOpen, onOpenDrawer, drawerOpen }: Props = $props();
</script>

<header class="app-header">
	{#if authenticated}
		<button
			type="button"
			class="burger"
			onclick={onToggleMobileMenu}
			aria-label={mobileMenuOpen ? m.header_close_menu() : m.header_menu()}
			aria-expanded={mobileMenuOpen}
		>
			<NdwIcon name={mobileMenuOpen ? 'close' : 'menu_burger'} />
		</button>
	{/if}

	<a href="/" class="brand"><b>AWG</b> MANAGER</a>

	{#if authenticated}
		<div class="tools">
			<SaveStatus />
			<UpdateIndicator />
			<NotificationCenter {authenticated} />
			<span class="gear" class:open={drawerOpen}>
				<IconButton ariaLabel={m.header_panel()} onclick={onOpenDrawer}>
					<NdwIcon name="settings" />
				</IconButton>
			</span>
		</div>
	{/if}
</header>

<style>
	.app-header {
		position: fixed;
		top: 0;
		left: 0;
		right: 0;
		z-index: var(--z-sticky-header);
		height: var(--app-header-height);
		display: flex;
		align-items: center;
		gap: 16px;
		padding: 0 24px;
		background: var(--color-bg-secondary);
		border-bottom: 1px solid var(--color-border);
	}

	.brand {
		color: var(--color-accent);
		font-size: 22px;
		font-weight: 400;
		letter-spacing: 0.06em;
		text-decoration: none;
		white-space: nowrap;
	}

	.brand b {
		font-weight: 500;
	}

	.tools {
		display: inline-flex;
		align-items: center;
		gap: 8px;
		margin-left: auto;
	}

	.gear {
		display: inline-flex;
		border: 1px solid transparent;
		border-radius: var(--radius);
	}

	.gear.open {
		border-color: var(--color-accent);
	}

	.burger {
		display: none;
		padding: 4px;
		border: none;
		background: none;
		color: var(--color-text-primary);
		cursor: pointer;
	}

	@media (pointer: coarse) {
		.burger {
			min-width: 40px;
			min-height: 40px;
			align-items: center;
			justify-content: center;
		}
	}

	@media (max-width: 960px) {
		.app-header {
			padding: 0 16px;
		}

		.burger {
			display: inline-flex;
		}
	}

	/* Телефон: счётчик уведомлений и шестерёнка по 40px
	   вместе с надписью на 360px не помещались — шестерёнка уходила за край. */
	@media (max-width: 480px) {
		.app-header {
			gap: 8px;
			padding: 0 8px;
		}

		.brand {
			min-width: 0;
			overflow: hidden;
			text-overflow: ellipsis;
			font-size: 18px;
			letter-spacing: 0.02em;
		}

		.tools {
			gap: 0;
		}
	}

	/* 320px: со значком обновления надпись иначе обрезается. */
	@media (max-width: 359px) {
		.brand {
			font-size: 16px;
		}
	}
</style>
