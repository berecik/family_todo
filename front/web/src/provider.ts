// The one data provider: the Rust crate front/provider, compiled to WebAssembly. Every type
// here is generated from the Rust types (wasm-bindgen and tsify write ./wasm/*.d.ts); nothing
// about the data is declared in TypeScript.
import type { Data } from "./wasm/family_todo_front";

export type {
  Data,
  DataSession,
  FamilyPeople,
  FamilyView,
  InvitationOffer,
  InvitationState,
  Joined,
  Member,
  ProviderError,
  Session,
  SessionUser,
  SignedIn,
  SignInConfig,
  SignInNonce,
  TodoListView,
  TodoView,
} from "./wasm/family_todo_front";

/**
 * Where the service is: VITE_API_URL at build time, else `/api` on the page's own origin (the
 * dev and preview servers, or the web server in front, pass it on to the Rust service).
 */
export function apiUrl(): string {
  return new URL(import.meta.env.VITE_API_URL ?? "/api", window.location.origin).href;
}

/** Loads the WebAssembly module and opens the provider of the service (`Data.connect`). */
export async function openData(): Promise<Data> {
  const wasm = await import("./wasm/family_todo_front");
  await wasm.default();
  return wasm.Data.connect(apiUrl());
}
