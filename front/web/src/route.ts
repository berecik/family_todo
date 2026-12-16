// The address after `#`: `#/` the lists, `#/families/<id>/lists/<id>` the todos of a list,
// `#/families/<id>/people` the members and invitations of a family.
import { useEffect, useState } from "react";

export type Route =
  | { screen: "lists" }
  | { screen: "todos"; familyId: bigint; listId: bigint }
  | { screen: "people"; familyId: bigint };

export function peopleHref(familyId: bigint): string {
  return `#/families/${familyId}/people`;
}

export function parseRoute(hash: string): Route {
  const people = /^#\/families\/(\d+)\/people$/.exec(hash);
  if (people) return { screen: "people", familyId: BigInt(people[1]) };
  const found = /^#\/families\/(\d+)\/lists\/(\d+)$/.exec(hash);
  return found ? { screen: "todos", familyId: BigInt(found[1]), listId: BigInt(found[2]) } : { screen: "lists" };
}

export function todosHref(familyId: bigint, listId: bigint): string {
  return `#/families/${familyId}/lists/${listId}`;
}

export function useRoute(): Route {
  const [hash, setHash] = useState(window.location.hash);
  useEffect(() => {
    const changed = () => setHash(window.location.hash);
    window.addEventListener("hashchange", changed);
    return () => window.removeEventListener("hashchange", changed);
  }, []);
  return parseRoute(hash);
}
