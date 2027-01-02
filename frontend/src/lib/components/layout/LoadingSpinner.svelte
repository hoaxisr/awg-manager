<script lang="ts">
	interface Props {
		size?: 'sm' | 'md' | 'lg';
		message?: string;
	}

	let { size = 'md', message }: Props = $props();
</script>

<div class="loading">
	<div class="ring {size}"></div>
	{#if message}<p>{message}</p>{/if}
</div>

<style>
	.loading {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 8px;
	}

	.ring {
		border: 2px solid var(--color-text-muted);
		border-top-color: transparent;
		border-radius: 50%;
		animation: turn 1s linear infinite;
	}

	.sm {
		width: 16px;
		height: 16px;
	}

	.md {
		width: 32px;
		height: 32px;
	}

	.lg {
		width: 48px;
		height: 48px;
	}

	p {
		color: var(--color-text-muted);
	}

	@keyframes turn {
		to {
			transform: rotate(360deg);
		}
	}
</style>
