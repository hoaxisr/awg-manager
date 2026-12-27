<script lang="ts">
	import SideDrawer from '$lib/components/ui/SideDrawer.svelte';
	import NotificationBell from './NotificationBell.svelte';
	import NotificationList from './NotificationList.svelte';
	import { m } from '$lib/i18n';

	interface Props {
		authenticated: boolean;
	}

	let { authenticated }: Props = $props();

	let open = $state(false);
</script>

{#if authenticated}
	<NotificationBell onclick={() => (open = true)} />

	<SideDrawer {open} onClose={() => (open = false)} title={m.notif_title()}>
		<NotificationList onnavigate={() => (open = false)} />

		{#snippet footer()}
			<div class="notif-footer">
				<span class="notif-retention">{m.notif_retention()}</span>
				<a class="notif-journal" href="/logs" onclick={() => (open = false)}>{m.notif_open_log()}</a>
			</div>
		{/snippet}
	</SideDrawer>
{/if}

<style>
	.notif-footer {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 0.5rem;
		font-size: 12px;
		color: var(--color-text-muted);
	}

	.notif-journal {
		color: var(--color-accent);
		white-space: nowrap;
	}
</style>
