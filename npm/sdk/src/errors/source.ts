/** Why a pack source could not be parsed or resolved. */
export type SourceErrorCode =
	| "invalid"
	| "unknown-namespace"
	| "namespace"
	| "registry"
	| "no-tags"
	| "not-listed"
	| "tier"
	| "version"
	| "attestation"
	| "fetch";

/** A pack source that cannot be parsed or resolved; the message matches cuilo's where cuilo has one. */
export class SourceError extends Error {
	/** What went wrong. */
	readonly code: SourceErrorCode;

	constructor(code: SourceErrorCode, message: string, options?: ErrorOptions) {
		super(message, options);
		this.name = "SourceError";
		this.code = code;
	}
}

/** Why the directory index could not be read. */
export type DirectoryErrorCode = "missing" | "http" | "network" | "too-large" | "invalid";

/** The community directory's index could not be read. */
export class DirectoryError extends Error {
	/** `missing` when GitHub answers that the directory or its `index` branch does not exist yet. */
	readonly code: DirectoryErrorCode;
	/** The HTTP status, when a server answered. */
	readonly status: number | undefined;

	constructor(code: DirectoryErrorCode, message: string, options?: ErrorOptions & { status?: number }) {
		super(message, options);
		this.name = "DirectoryError";
		this.code = code;
		this.status = options?.status;
	}
}
