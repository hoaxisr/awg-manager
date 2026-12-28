<!-- Состояние строки и причина под ним. -->
<script lang="ts">
	import { StatusDot, type StatusDotVariant } from '$lib/components/ui';

	interface Props {
		dot: StatusDotVariant;
		text: string;
		reason?: string;
	}

	let { dot, text, reason }: Props = $props();
</script>

<span class="status"><StatusDot variant={dot} />{text}</span>
{#if reason}<span class="reason">{reason}</span>{/if}

<style>
	.status {
		display: inline-flex;
		align-items: center;
		gap: 8px;
		white-space: nowrap;
	}

	.reason {
		display: block;
		max-width: 340px;
		margin-top: 2px;
		font-size: 13px;
		color: var(--color-text-muted);
		overflow-wrap: anywhere;
	}

	/* Та же граница, на которой .kv-table складывается в блоки. */
	@media (max-width: 760px) {
		.reason {
			max-width: none;
		}
	}
</style>
