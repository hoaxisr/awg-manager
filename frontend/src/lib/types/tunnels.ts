// ─────────────────────────────────────────────
// #region Tunnels — config, state, list items
// ─────────────────────────────────────────────

export interface WarpAutopilotInfo {
	profileId: string;
	profileName?: string;
	state: string;
	message?: string;
}

// #endregion

// ─────────────────────────────────────────────
// #region External & System Tunnels
// ─────────────────────────────────────────────

export interface ASCParamsBase {
	jc: number;
	jmin: number;
	jmax: number;
	s1: number;
	s2: number;
	h1: string;
	h2: string;
	h3: string;
	h4: string;
}

export interface ASCParamsExtended extends ASCParamsBase {
	s3: number;
	s4: number;
	i1: string;
	i2: string;
	i3: string;
	i4: string;
	i5: string;
	// AWG 3.0 device params (kernel mode only). Optional: only present/edited
	// when the ASCEditor runs in awg3 mode.
	headerProtectionKey?: string;
	contentPaddingAddition?: string;
	rekeyAfterTime?: string;
	rekeyTimeout?: string;
	rejectAfterTime?: string;
	keepaliveTimeout?: string;
	maxHandshakeAttempts?: string;
	// AWG 3.1 device flags (kernel mode, module 3.1+). RandomTrailers is not
	// negotiated on the wire and has to be on at both ends.
	randomTrailers?: boolean;
	disableCookies?: boolean;
}

export type ASCParams = ASCParamsBase | ASCParamsExtended;

// #endregion

// ─────────────────────────────────────────────
// #region PingCheck — status, logs, native config
// ─────────────────────────────────────────────

// #endregion
