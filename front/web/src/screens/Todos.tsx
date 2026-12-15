import { useState, type FormEvent } from "react";

import { useActions, useLists, useTodos } from "../hooks";
import type { ProviderError, Todo } from "../provider";
import { openText } from "./Lists";

/** A due date (Django's `2026-12-24`) as this reader's locale writes a day. */
export function dueText(due: string): string {
  const [year, month, day] = due.split("-").map(Number);
  return new Date(year, month - 1, day).toLocaleDateString(undefined, { day: "numeric", month: "short" });
}

function TodoRow({ todo, failed }: { todo: Todo; failed: (error: ProviderError | null) => void }) {
  const { setTodoDone, renameTodo, deleteTodo } = useActions();
  const [busy, setBusy] = useState(false);
  const [draft, setDraft] = useState<string | null>(null);

  async function act(work: () => Promise<unknown>) {
    setBusy(true);
    failed(null);
    try {
      await work();
      setDraft(null);
    } catch (thrown) {
      failed(thrown as ProviderError);
    } finally {
      setBusy(false);
    }
  }

  if (draft !== null) {
    const rename = (event: FormEvent) => {
      event.preventDefault();
      void act(() => renameTodo(todo.id, draft));
    };
    return (
      <li className="card row">
        <form className="row__edit" onSubmit={rename} aria-label={`Rename ${todo.title}`}>
          <input
            aria-label="Title"
            value={draft}
            autoFocus
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={(e) => e.key === "Escape" && setDraft(null)}
          />
          <button className="button button--primary" type="submit" disabled={busy || draft.trim() === ""}>
            Save
          </button>
          <button className="button button--quiet" type="button" onClick={() => setDraft(null)}>
            Cancel
          </button>
        </form>
      </li>
    );
  }

  return (
    <li className={todo.done ? "card row row--done" : "card row"} aria-busy={busy}>
      <label className="check">
        <input
          type="checkbox"
          checked={todo.done}
          disabled={busy}
          onChange={(e) => void act(() => setTodoDone(todo.id, e.target.checked))}
        />
        {/* the text is Django's `label` member, from the generated code */}
        <span className="row__title">{todo.label}</span>
      </label>
      <span className="row__meta">
        {todo.due && <span className="chip">Due {dueText(todo.due)}</span>}
        {todo.is_assigned && <span className="chip chip--accent">Assigned</span>}
      </span>
      <button
        className="button button--quiet"
        aria-label={`Rename ${todo.title}`}
        disabled={busy}
        onClick={() => setDraft(todo.title)}
      >
        Rename
      </button>
      <button
        className="button button--quiet button--danger"
        aria-label={`Delete ${todo.title}`}
        disabled={busy}
        onClick={() => void act(() => deleteTodo(todo.id))}
      >
        Delete
      </button>
    </li>
  );
}

export function Todos({ familyId, listId }: { familyId: bigint; listId: bigint }) {
  const lists = useLists(familyId);
  const todos = useTodos(listId);
  const { addTodo } = useActions();
  const [title, setTitle] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ProviderError | null>(null);
  const list = lists.data?.find((l) => l.id === listId);

  async function add(event: FormEvent) {
    event.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await addTodo(listId, title);
      setTitle("");
    } catch (thrown) {
      setError(thrown as ProviderError);
    } finally {
      setBusy(false);
    }
  }

  const shown = error ?? todos.error ?? lists.error;
  return (
    <main className="page">
      <a className="back" href="#/">
        ← All lists
      </a>
      <div className="heading">
        <h1 className="title">{list?.title ?? "List"}</h1>
        {list && (
          <span className={list.open_count === 0n ? "pill pill--done" : "pill"} aria-live="polite">
            {openText(list.open_count)}
          </span>
        )}
      </div>
      <form className="add" onSubmit={add} aria-label="Add a todo">
        <input
          aria-label="New todo"
          placeholder="Add a todo…"
          value={title}
          onChange={(e) => setTitle(e.target.value)}
        />
        <button className="button button--primary" type="submit" disabled={busy || title.trim() === ""}>
          Add
        </button>
      </form>
      <div role="alert" className="alert-slot">
        {shown && <p className="notice notice--error">{shown.message}</p>}
      </div>
      {todos.data?.length === 0 && <p className="quiet card">Nothing here yet. Add the first todo above.</p>}
      <ul className="stack" aria-label="Todos">
        {todos.data?.map((todo) => (
          <TodoRow key={String(todo.id)} todo={todo} failed={setError} />
        ))}
      </ul>
    </main>
  );
}
