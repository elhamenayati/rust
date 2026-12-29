import * as api from "./api.js";

const FILTERS = {
  all: { matches: () => true, empty: "Nothing to do yet. Add your first to-do above." },
  active: { matches: (todo) => !todo.completed, empty: "All done. Nothing left to do." },
  completed: { matches: (todo) => todo.completed, empty: "Nothing completed yet." },
};

const byId = (id) => document.getElementById(id);
const newTitle = byId("new-title");
const addButton = byId("add").querySelector("button");
const errorBox = byId("error");
const list = byId("list");

/** Each to-do on the page, newest first: its latest data and its list item. */
let items = [];
let filter = "all";
let loaded = false;

/** Runs an API call, showing its error if it fails. Resolves to whether it succeeded. */
async function attempt(action) {
  let problem = null;
  try {
    await action();
  } catch (error) {
    problem = error.message;
  }
  errorBox.hidden = problem === null;
  errorBox.querySelector("span").textContent = problem;
  byId("retry").hidden = loaded;
  return problem === null;
}

/** Brings everything but the items' own content up to date. */
function refresh() {
  const hadFocus = list.contains(document.activeElement);
  const { matches, empty } = FILTERS[filter];
  let visible = 0;
  for (const { todo, element } of items) {
    element.hidden = !matches(todo);
    if (!element.hidden) visible++;
  }
  const remaining = items.filter(({ todo }) => !todo.completed).length;

  list.hidden = visible === 0;
  byId("message").hidden = visible > 0;
  byId("message").textContent = items.length === 0 ? FILTERS.all.empty : empty;
  byId("remaining").textContent = items.length === 0 ? "" : `${remaining} of ${items.length} left`;
  byId("filters").hidden = false;
  for (const button of byId("filters").children) {
    button.setAttribute("aria-pressed", button.dataset.filter === filter);
  }
  // Someone using the keyboard shouldn't start over when their item goes away.
  if (hadFocus && !document.activeElement?.checkVisibility()) newTitle.focus();
}

function createItem(todo) {
  const element = byId("item").content.firstElementChild.cloneNode(true);
  const view = element.querySelector(".view");
  const checkbox = view.querySelector("input");
  const editButton = view.querySelector(".edit");
  const deleteButton = view.querySelector(".delete");
  const editor = element.querySelector("form");
  const draft = editor.querySelector("input");
  const item = { todo, element };
  let busy = false;

  function show() {
    const { title, completed } = item.todo;
    checkbox.checked = completed;
    view.classList.toggle("completed", completed);
    view.querySelector("span").textContent = title;
    editButton.setAttribute("aria-label", `Edit ${title}`);
    deleteButton.setAttribute("aria-label", `Delete ${title}`);
    draft.setAttribute("aria-label", `Edit ${title}`);
  }

  async function whileBusy(action) {
    busy = true;
    element.setAttribute("aria-busy", "true");
    const succeeded = await attempt(action);
    element.removeAttribute("aria-busy");
    busy = false;
    return succeeded;
  }

  async function update(changes) {
    const succeeded = await whileBusy(async () => {
      item.todo = await api.updateTodo(item.todo.id, changes);
    });
    show(); // after a failure too, to put the checkbox back
    refresh();
    return succeeded;
  }

  function setEditing(editing) {
    view.hidden = editing;
    editor.hidden = !editing;
    if (editing) {
      draft.value = item.todo.title;
      draft.focus();
    } else {
      editButton.focus();
    }
  }

  // One change at a time. Disabling the controls instead would lose the focus.
  element.addEventListener(
    "click",
    (event) => {
      if (!busy) return;
      event.preventDefault();
      event.stopPropagation();
    },
    { capture: true },
  );
  checkbox.addEventListener("change", () => update({ completed: checkbox.checked }));
  editButton.addEventListener("click", () => setEditing(true));
  editor.querySelector(".cancel").addEventListener("click", () => setEditing(false));
  editor.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && !busy) setEditing(false);
  });
  editor.addEventListener("submit", async (event) => {
    event.preventDefault();
    const title = draft.value.trim();
    if (!title || busy) return;
    // Keep the editor open on failure so the text isn't lost.
    if (title === item.todo.title || (await update({ title }))) setEditing(false);
  });
  deleteButton.addEventListener("click", async () => {
    if (!(await whileBusy(() => api.deleteTodo(item.todo.id)))) return;
    const hadFocus = element.contains(document.activeElement);
    items = items.filter((other) => other !== item);
    element.remove();
    refresh();
    if (hadFocus) newTitle.focus();
  });

  show();
  return item;
}

async function load() {
  await attempt(async () => {
    items = (await api.listTodos()).map(createItem);
    list.replaceChildren(...items.map(({ element }) => element));
    loaded = true;
    newTitle.disabled = false;
    refresh();
  });
  if (!loaded) byId("message").hidden = true;
}

let adding = false;

function updateAddButton() {
  addButton.disabled = adding || !newTitle.value.trim();
}

newTitle.addEventListener("input", updateAddButton);

byId("add").addEventListener("submit", async (event) => {
  event.preventDefault();
  const title = newTitle.value.trim();
  if (!title || adding) return;

  adding = true;
  updateAddButton();
  await attempt(async () => {
    const item = createItem(await api.createTodo(title));
    items.unshift(item);
    list.prepend(item.element);
    newTitle.value = "";
    refresh();
  });
  adding = false;
  updateAddButton();
});

byId("filters").addEventListener("click", (event) => {
  if (!event.target.dataset.filter) return;
  filter = event.target.dataset.filter;
  refresh();
});

byId("retry").addEventListener("click", () => {
  errorBox.hidden = true;
  byId("message").hidden = false;
  load();
});

load();
