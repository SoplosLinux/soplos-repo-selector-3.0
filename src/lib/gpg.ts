// Mirrors the Rust GpgKey struct in src-tauri/src/commands/gpg.rs.
export interface GpgKey {
  name: string;
  path: string;
  format: string;
  description: string;
  unused: boolean;
  fingerprint: string;
  expiry: string | null;
}
