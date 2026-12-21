import { useEffect, useRef, useState, type FormEvent } from "react";

import { shown as visible } from "../account";
import { useQuery, useWrite } from "../generated/hooks";
import { Todo, TodoList } from "../generated/models";
import type { ProviderError, TodoView } from "../provider";
import { openText } from "./Lists";

/** A due date (Django's `2026-12-24`) as this reader's locale writes a day. */
export function dueText(due: string): string {
  const [year, month, day] = due.split("-").map(Number);
  return new Date(year, month - 1, day).toLocaleDateString(undefined, { day: "numeric", month: "short" });
}

/**
 * How long the rows stay inert after a change has been drawn. A write can move a row (a done
 * todo sorts last), so the second tap of a quick double tap would land on ANOTHER todo: no row
 * takes an action from the start of a write until this long after its result is on the screen.
 */
export const SETTLE_MS = 400;

/** One gate for every row of a list: see SETTLE_MS. */
interface Gate {
  /** A write of some row is on its way: the rows show as disabled. */
  writing: boolean;
  /** Whether a tap may act now. */
  open(): boolean;
  /** Runs a row's write, alone. */
  write(work: () => Promise<unknown>): Promise<boolean>;
}

function TodoRow({ todo, gate }: { todo: TodoView; gate: Gate }) {
  const { update, remove, call } = useWrite();
  const [draft, setDraft] = useState<string | null>(null);
  const renameButton = useRef<HTMLButtonElement>(null);
  const wasEditing = useRef(false);

  // back from the rename form: the keyboard's place is the button that opened it
  useEffect(() => {
    if (draft === null && wasEditing.current) renameButton.current?.focus();
    wasEditing.current = draft !== null;
  }, [draft]);

  if (draft !== null) {
    const rename = async (event: FormEvent) => {
      event.preventDefault();
      if (await gate.write(() => call((session) => session.renameTodo(todo.id, draft)))) setDraft(null);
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
          <button className="button button--primary" type="submit" disabled={gate.writing || draft.trim() === ""}>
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
    <li className={todo.done ? "card row row--done" : "card row"}>
      <label className="check">
        {/* named by the title: "checked" already says it is done, the ✓ of the label is for the eye */}
        <input
          type="checkbox"
          aria-label={todo.title}
          checked={todo.done}
          disabled={gate.writing}
          onChange={() => void gate.write(() => update(Todo, todo.id, { done: !todo.done }))}
        />
        {/* the text is Django's `label` member, from the generated code */}
        <span className="row__title" aria-hidden="true">
          {todo.label}
        </span>
      </label>
      <span className="row__meta">
        {todo.due && <span className="chip">Due {dueText(todo.due)}</span>}
        {todo.is_assigned && <span className="chip chip--accent">Assigned</span>}
      </span>
      <button
        ref={renameButton}
        className="button button--quiet"
        aria-label={`Rename ${todo.title}`}
        disabled={gate.writing}
        onClick={() => gate.open() && setDraft(todo.title)}
      >
        Rename
      </button>
      <button
        className="button button--quiet button--danger"
        aria-label={`Delete ${todo.title}`}
        disabled={gate.writing}
        onClick={() => void gate.write(() => remove(Todo, todo.id))}
      >
        Delete
      </button>
    </li>
  );
}

export function Todos({ familyId, listId }: { familyId: bigint; listId: bigint }) {
  const lists = useQuery(TodoList.objects.filter(TodoList.fields.FAMILY_ID.exact(familyId)));
  const todos = useQuery(Todo.objects.filter(Todo.fields.LIST_ID.exact(listId)));
  const { call } = useWrite();
  const [title, setTitle] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ProviderError | null>(null);
  const list = lists.rows?.find((l) => l.id === listId);

  // The rows' gate. `redrawn` is set when a write is done and cleared when its result (the
  // todos read again) is on the screen; the rows open SETTLE_MS after that.
  const [writing, setWriting] = useState(false);
  const acting = useRef(false);
  const redrawn = useRef(true);
  const settledAt = useRef(0);
  useEffect(() => {
    if (!redrawn.current) {
      redrawn.current = true;
      settledAt.current = performance.now() + SETTLE_MS;
    }
  }, [todos.rows, todos.error]);
  const gate: Gate = {
    writing,
    open: () => !acting.current && redrawn.current && performance.now() >= settledAt.current,
    async write(work) {
      if (!gate.open()) return false;
      acting.current = true;
      setWriting(true);
      setError(null);
      try {
        await work();
        return true;
      } catch (thrown) {
        setError(visible(thrown));
        return false;
      } finally {
        // the reads have been told (also after a failure: a row may be gone)
        redrawn.current = false;
        acting.current = false;
        setWriting(false);
      }
    },
  };

  async function add(event: FormEvent) {
    event.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await call((session) => session.addTodo(listId, title));
      setTitle("");
    } catch (thrown) {
      setError(visible(thrown));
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
        <input aria-label="New todo" placeholder="Add a todo…" value={title} onChange={(e) => setTitle(e.target.value)} />
        <button className="button button--primary" type="submit" disabled={busy || title.trim() === ""}>
          Add
        </button>
      </form>
      <div role="alert" className="alert-slot">
        {shown && <p className="notice notice--error">{shown.message}</p>}
      </div>
      {todos.rows?.length === 0 && <p className="quiet card">Nothing here yet. Add the first todo above.</p>}
      <ul className="stack" aria-label="Todos" aria-busy={writing}>
        {/* keyed by the todo: a row that moves keeps its own state and focus */}
        {todos.rows?.map((todo) => (
          <TodoRow key={String(todo.id)} todo={todo} gate={gate} />
        ))}
      </ul>
    </main>
  );
}
