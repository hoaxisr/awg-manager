<!-- «Поддержать проект»: открывается из панели по шестерёнке. -->
<script lang="ts">
	import { Modal } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { donateModalOpen, closeDonateModal } from '$lib/stores/donateModal';
</script>

<Modal
	open={$donateModalOpen}
	title={m.header_donate()}
	size="sm"
	onclose={closeDonateModal}
>
	<p class="donate-intro">
		{m.app_donate_intro_1()}
	</p>
	<p class="donate-intro">
		{m.app_donate_intro_2()}
	</p>
	<div class="donate-wallets">
		<div class="donate-wallet">
			<span class="donate-wallet-label">USDT / ETH</span>
			<code class="donate-wallet-addr">0x7eae43b82157f2e4ea233eddf5d9ce19a1064f04</code>
		</div>
		<div class="donate-wallet">
			<span class="donate-wallet-label">USDT / Tron</span>
			<code class="donate-wallet-addr">TDisGwxj2AopFzT2VQ9JwY6QDyjChUP5EA</code>
		</div>
		<div class="donate-wallet">
			<span class="donate-wallet-label">Boosty</span>
			<a class="donate-wallet-link" href="https://boosty.to/awgm_hoaxisr/donate" target="_blank" rel="noopener">boosty.to/awgm_hoaxisr/donate</a>
		</div>
		<div class="donate-wallet">
			<span class="donate-wallet-label">{m.app_donate_yoomoney()}</span>
			<a class="donate-wallet-link" href="https://yoomoney.ru/fundraise/1GF36UHR07L.260312" target="_blank" rel="noopener">yoomoney.ru/fundraise</a>
		</div>
		<div class="donate-wallet">
			<span class="donate-wallet-label">{m.app_donate_any_amount()}</span>
			<a class="donate-wallet-link" href="https://yoomoney.ru/to/4100119477098112/0" target="_blank" rel="noopener">yoomoney.ru/to/4100119477098112</a>
		</div>
	</div>
</Modal>

<style>
	.donate-intro {
		font-size: 0.8125rem;
		color: var(--text-secondary);
		margin: 0 0 0.75rem;
	}

	.donate-wallets {
		display: flex;
		flex-direction: column;
		gap: 1rem;
	}

	.donate-wallet {
		display: flex;
		flex-direction: column;
		gap: 0.375rem;
	}

	.donate-wallet-label {
		font-size: 0.75rem;
		font-weight: 600;
		color: var(--text-muted);
		text-transform: uppercase;
		letter-spacing: 0.03em;
	}

	.donate-wallet-addr {
		font-size: 0.8125rem;
		color: var(--text-primary);
		background: var(--bg-tertiary);
		padding: 0.5rem 0.75rem;
		border-radius: var(--radius-sm);
		word-break: break-all;
		user-select: all;
	}

	.donate-wallet-link {
		font-size: 0.8125rem;
		color: var(--accent);
		background: var(--bg-tertiary);
		padding: 0.5rem 0.75rem;
		border-radius: var(--radius-sm);
	}
</style>
