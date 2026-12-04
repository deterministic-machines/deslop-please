# The IR

Draft, version 0. Every lint runs on it and every fixture passes; it can
still change.

The IR is a description of a workspace that a lint can run on without the
source. A producer reads one language and writes the IR; deslop-please reads
the IR and knows nothing of the language's syntax. The Tree-sitter frontends
are producers. So is any program that writes the same thing to a file.

The examples here use an indented notation. The notation is not the format:
the IR is plain records and trees, written to a file as [Encoding](#encoding)
says. `deslop-please --write-ir <path>` writes a workspace's IR, and
`deslop-please --from-ir <path>` lints the IR a file holds.

## Rules

1. **Facts, not answers.** The IR says what the program is and does. It never
   says what a lint concludes: that a function is a wrapper, that a use only
   reads a value, that a field may escape. deslop-please works those out.
2. **Name always, symbol when sure.** Whatever names something carries the
   name as the source writes it. It carries a symbol too only when the
   producer is sure what the name stands for.
3. **Never guess, never drop.** A wrong symbol makes a lint say something
   false. A missing symbol makes it say less. So a producer that cannot
   resolve a name still writes the node, with its name and no symbol. It does
   not leave the node out: a lint that shows nobody outside a type touches a
   field must see the `.items` it could not place.
4. **What a producer cannot lower is `other`.** A construct outside the
   vocabulary is an `other` node holding whatever parts of it could be
   lowered. A reader takes a kind it does not know for `other`. So the
   vocabulary can grow without breaking a producer or a lint.

Rules 2 to 4 are what "partial is fine" means. A syntax-only producer writes
few symbols and many bare names; one with a type checker writes more symbols.
Both are valid, and the second only makes the lints see more.

## What a file holds

| Part | Holds |
|---|---|
| header | `version`, and the `producer`'s name |
| files | every source file |
| defs | every definition, each with its body |

### File

| Field | Meaning |
|---|---|
| `path` | relative to the workspace's root, `/`-separated |
| `lines` | every line of its text, blank and comment lines too |
| `module` | the symbol of the module it belongs to |
| `test` | it is test code |
| `bench` | it is a benchmark's, which times what it runs as its work |
| `body` | what is written in it outside any def and any module written inside it, as a node: statements at the top of a script, macros among its items |

## Symbol

A string that names one definition, and nothing else in the file. deslop-please
compares symbols and never takes them apart.

A symbol with a def in the file is the workspace's. A symbol without one is
outside it: `std::time::Instant::now`. Symbols outside the workspace are
written as their language names them, since deslop-please looks them up in its
own tables: `std::thread::sleep`, `time.Sleep`, `Date.now`.

Two definitions the language gives one path (a method of two trait `impl`s, a
function behind two `cfg`s) get two symbols; how is the producer's choice.

A syntax-only producer does not know where a thing outside the workspace is
defined, only how it is written. The Tree-sitter producer writes a name no
def of the workspace answers as the path its file imports it by: the first
segment read through the imports of the module it is written in and of those
around it in the file, and the rest as written. `use std::thread;` then
`thread::sleep(d)` is `std::thread::sleep`. It writes none for a name of one
segment that no import gives, for a path that starts at `crate`, `self`,
`super`, `Self` or a package of the workspace, for a symbol a def of the
workspace has, and for a Rust `field`.

In Go, a name outside the workspace is written as the path of the package it
is imported from, then each member after a `.`: `import "time"` then
`time.Sleep(d)` is `time.Sleep`, and `synctest.Test` from
`"testing/synctest"` is `testing/synctest.Test`. A Go `field` on a package's
name is written so too. It writes none for a package of the workspace.

In Python, a name outside the workspace is written as the dotted path its
first segment is imported from, then the rest: `import os` then
`os.path.join(p)` is `os.path.join`, and `from collections import deque`
then `deque()` is `collections.deque`. A path of more than one segment that
no import gives is written as it is. A chain of `field`s read from a `name`,
that no def of the workspace answers, is written so too: `np.zeros` after
`import numpy as np` is `numpy.zeros`.

In TypeScript, a name outside the workspace is written as the specifier of
the module it is imported from, `node:` left off, then the name a named
import takes from it, then the rest after a `.`: `import { setTimeout } from
"node:timers/promises"` then `setTimeout(f)` is `timers/promises.setTimeout`,
and `import * as path from "path"` then `path.join(a)` is `path.join`. A name
no import gives is written as it is: `Date.now`. A chain of `field`s read
from a `name` is written so too.

## Def

One for each package, module, type, `impl` block, function, field, variant and
constant.

| Field | Meaning |
|---|---|
| `symbol` | its symbol |
| `kind` | `package`, `module`, `type`, `impl`, `function`, `field`, `variant`, `constant` |
| `name` | how its module writes it: `Ready`, `Ready::new`, `<u64 as Display>::fmt` |
| `in` | the module or package it is written in; for a package, the package whose directory holds it |
| `of` | what it is written for: a type, for its fields, variants and methods, wherever they are written; a variant, for its fields |
| `file`, `line` | where it is written |
| `language` | for a package: the language it and everything in it is written in |
| `test` | it is test code, and so is everything in it |
| `exported` | the language lets code outside its module or type name it |
| `implements` | for an `impl` block, and for what is written in one: the trait or interface it is written to satisfy, as a type |
| `type` | a field's or constant's type; a function's return type; the type an `impl` block is for; what a type alias stands for |
| `params` | a function's parameters in order, each a `name`, a `type`, and a `default`: the value it takes when a call gives none, as a node; a receiver is the first, with `receiver` set |
| `bounds` | the types its generic parameters, its bounds and its `where` clause name, and the supertypes a type is written to extend |
| `annotations` | the attributes or decorators written on it, each a node |
| `body` | what is written in it and in no def inside it, as a node |

`in` and `of` are two different parents. A Rust `impl` block and a Go method
can be written away from their type: `in` says where the text is, `of` says
what it belongs to.

Every def may have a body, not only a function: a constant's is its value; a
module's, an `impl` block's or a trait's is the macros written among its
items. A def with no `body` was not read; one with an empty `block` was read
and holds nothing.

## Type

A type as it is written: a `name`, a `symbol` when the producer is sure, the
`args` it is applied to, and its `line`. `Option<Arc<Queue>>` is `Option`
applied to `Arc` applied to `Queue`.

What a language builds types with and gives no name of its own is written with
a name and no symbol: `&` and `&mut` for Rust's references, `*` for a Go
pointer, `[]` for a slice or array, `()` for a tuple. Each takes what it is
built from as `args`.

Rust's are `&`, `&mut`, `*const`, `*mut`, `[]`, `()`, `!`, `fn` (its
parameters as one `()`, then what it returns), `impl`, `dyn`, `+` (each
bound), `as` (`<T as Trait>`: `T`, then `Trait`) and `for` (`for<'a> ..`). A
lifetime is an arg named as written: `&'a str` is `&` applied to `'a` and
`str`. A type of another shape is named by its text.

Go's are `*`, `[]` (a slice), `[N]` (an array, named by its length as
written, which it also takes as args when the length names a constant),
`[...]`, `map` (the key, then the value), `chan`, `<-chan` and `chan<-`,
`fn` (its parameters as one `()`, then its result), `struct` and
`interface` (the types of their members), `...` (a variadic parameter), and
`~` and `|` (a constraint's terms). A function's several results are one
`()`. A type of another package is named `pkg.T`.

Python's are the annotations: a name or a dotted path is a type of that name;
`X[A, B]` is `X` applied to `A` and `B`; `A | B` is a type named `|` of its
members; a string that holds a path is that path, written ahead of its
definition. Anything else is named by its text. Every part of an annotation
is at the line it starts on.

TypeScript's are `|` and `&` (their members), `[]` (an array's element, or
`T` and `K` for `T[K]`), `()` (a tuple's elements), `readonly`, `?`, `...`,
`keyof`, `infer`, `is` and `asserts` (what they apply to), `typeof` (what it
queries, named by its text and applied to the type arguments given it), `fn`
and `new` (the parameters as one `()`, what is returned, then the bounds of
its generic parameters), `{}` (the types of an object type's members) and
`?:` (a conditional type's four parts). A name or a dotted path is a type of
that name; `X<A, B>` is `X` applied to `A` and `B`. A predefined type, a
literal and `this` are named by their text and have no symbol. A type of
another shape is named by its text, applied to the types written in it.

## Node

A body is a tree of nodes. A node's children are what it is made from, so what
runs first is deepest.

| Field | Meaning |
|---|---|
| `kind` | one of the kinds below |
| `line` | where it is written |
| `name` | the text the source writes for it: an identifier, a path, an operator, a literal |
| `symbol` | what `name` stands for, when the producer is sure |
| `type` | for a `let`, and a Python `assign` or `annotated`: the type written on it; for a TypeScript `call`, the type arguments it is given; for a TypeScript `closure`, what it returns; for a TypeScript `other` that casts or holds types, those types |
| `children` | its parts, in the order the kind gives |

### Kinds

| Kind | Is | `name` | Children |
|---|---|---|---|
| `name` | a def named by its path | the path | the types written in the path: `Vec::<u32>::new` holds `u32` |
| `local` | a local, a parameter or the receiver | its name | none |
| `lit` | a literal | its text | none |
| `field` | a member of a value: a field, or a method named to be called | the member | the value |
| `index` | an element of a value | | the value, the index |
| `call` | a call | | what is called, then the arguments |
| `new` | a value made by naming its type and its fields | the type | an `init` for each field given; an `other` named `..` for a value the rest is taken from |
| `init` | one field of a `new` | the field | its value |
| `assign` | a write | | where to, what |
| `ref` | a borrow, or an address taken | `&` or `&mut` | the place |
| `let` | a local bound | its name | its value, if it is given one |
| `return` | a return | | the value, if any |
| `block` | parts that run in order, in one scope | | the parts |
| `branch` | parts of which one runs | | what is tested, then each arm |
| `loop` | parts that run any number of times | | what it runs over, what each turn binds, then its body |
| `closure` | a function written in place | | a `let` for each parameter, then its body |
| `op` | something worked out from its parts: an operator, a comparison, a macro | the operator or macro | its parts |
| `other` | anything else: a tuple, a cast, `?`, `*` | what the source calls it | its parts |

A method call is a `call` whose first child is a `field`: `q.push(x)` is

```
call
  field push
    local q
  local x
```

A `let` binds one name. A binding whose pattern is more than a name is an
`other` named `let`: the value, if any, then the pattern's parts, with a `let`
for each name it binds. An arm of a `branch` that tests a pattern is an
`other` named `arm`: the pattern's parts, the guard if any, then the value.

`op`, `branch` and `loop` say the code works something out. `other` says
nothing: it only holds its parts.

What is left for later, and is an `other` until then: `await`, `defer`, what
runs when a scope ends.

### Rust

How the Tree-sitter producer lowers what Rust writes:

- `self` is a `local`. A path is a `name` written with `::`. An identifier
  is a `local` when a parameter or a pattern of the def binds its name
  anywhere in it, and a `name` otherwise.
- `*x` is an `other` named `*`, `x?` one named `?`, `x.await` one named
  `.await` and `(x)` one named `()`, each holding `x`. `!x` and `-x` are
  `op`s with one part. A tuple is an `other` named `tuple`, an array one
  named `array`, `x as T` one named `as`, a range one named by its operator.
- A macro is an `op` named with its `!`, `println!`, holding its arguments as
  code where they parse as such, at the lines they are written on. `vec!`
  only builds a value and is an `other`.
- `x.m::<T>()` calls an `other` named `::<>` that holds the `field` and the
  types.
- A `new` whose type is written as a path with `::` also holds that path as
  a `name`.
- An item written in a block is a def of its own, and a `use` an import of
  its module; each leaves an `other` named by its syntax where it is written.
- A closure is a `closure`: a `let` for each parameter, then its body. A `for`
  is a `loop` of what it runs over, the binding of its pattern, and its body.
- An attribute is a `name` of its path, `#[test]`; a `call` of that path
  with an `other` named by the text of each argument,
  `#[tokio::test(start_paused = true)]`; or, for `#[path = "a.rs"]`, an
  `other` named `=` holding the `name` and a `lit` of the value.
  `pub(in path)` is an annotation too: an `other` named `pub` holding the
  path.
- What `#[cfg(..)]` leaves out of the build is left out of the IR.
- The methods of a trait's `impl` block, and its other items, have the
  block's `implements`.

### Go

How the Tree-sitter producer lowers what Go writes:

- A Go module, by its `go.mod`, is a `package` def; each directory of it with
  Go files is a `module` def, `in` it. A method is a `function` written in an
  `impl` def named by its receiver's type, whose `type` is that type; its
  receiver is its first parameter. A method of an interface is a `function`
  `of` the interface, whose receiver has a name of `_` and no type.
- `const` and `var` write a `constant` for each name; the first holds the
  value, or an `other` named `,` of the values. A struct's fields are
  `field`s, an embedded one named by its type's last segment.
- A type's underlying type, unless it is a struct or an interface, and the
  types an interface embeds or lists are its `bounds`, with the constraints
  of its type parameters. A Go type has no `type`.
- The receiver, a parameter and a local are `local`s, and so is `_`. Another
  identifier is a `name`; a builtin's has no symbol. A package before a
  selector is a `name`, and the selector a `field`.
- `&x` is a `ref`; `*x` an `other` named `*`; `!x`, `-x`, `^x` and `<-x`
  `op`s of one part; `(x)` an `other` named `()`; `x[i:j]` one named `[:]`;
  `x.(T)` one named `.()`; `T(x)` one named `as`, holding the type and the
  value; a list of values one named `,`; `f(xs...)` passes an `other` named
  `...`.
- `T{..}` is a `new` when `T` names a type, each field it gives an `init`
  named by its key or its place. A literal of a slice, an array, a map or a
  struct written in place is an `other` named `{}`, holding its type and its
  elements, each keyed one an `other` named `:`. `new(T)` is a `call` of
  `new`, holding the type. A type written where code goes is a `name`, or an
  `other` named as in [Type](#type).
- `a, b := x, y` is a `let` for each name; `a, b := f()` an `other` named
  `let`: the value, then a `let` for each name. `var` and `const` in a body
  are the same, with the type on each `let`. `a, b = x, y` is one `assign`
  of two `other`s named `,`; `x += y` an `assign` of `x` and an `op` named
  `+=` holding `y`; `x++` an `op` named `++`.
- `if`, `switch` and `select` are `branch`es, each case an `other` named
  `case` or `default`; a statement before one makes a `block` of the two. A
  `for` is a `loop`: what it ranges over and what each turn binds (an
  `other` named `=` of the targets, when it assigns them), or its condition,
  its body and its step.
- `go` and `defer` are `other`s named so, holding the call; `ch <- v` one
  named `<-`; a label one named `label`; `break`, `continue`, `goto` and
  `fallthrough` one each, named so; a type declared in a body one named
  `type`, holding the types it writes.
- `import "p"` binds the package's last segment, skipping a major version
  `/vN`; `import . "p"` brings in all it exports, and `import _ "p"` nothing.

### Python

How the Tree-sitter producer lowers what Python writes:

- Each top-level directory of an import root, and each file directly in one,
  is a `package` def; each directory and file below a `module` def, a
  directory's `__init__.py` being the directory itself. `import a.b` and
  `from .a import b` name a module of the workspace by its dotted path from a
  top-level package, or by dots counted up from the importing file's package;
  `from m import x` names the submodule `x` when there is one. An import in a
  package's `__init__.py`, outside every function, re-exports what it binds.
- A `class` or a `def` written directly in a module or in a class's body is
  a def; one written anywhere else is code where it is written. A class is a
  `type`, `of` the class it is written in; the classes it extends are its
  `bounds`, and its other arguments and its body's statements its `body`. A
  `def` is a `function`, `of` its class. Its first parameter is a receiver
  when it is named `self` and the method is no `staticmethod` or
  `classmethod`. Decorators are `annotations`, each the expression written.
- A name assigned outside every `def` and `class` is a `constant`, its value
  its `body`. One assigned in a class's body, outside its methods, is a
  `field` of the class the first time it is, and so is each `self.x` a method
  of it assigns. A field's type is its annotation; failing that, the type of
  the parameter it is assigned from, or of a literal, a call of a class or a
  collection its first value is; such a type asks for no symbol, since the
  code that writes it names it already.
- A method with no annotation of what it returns, that writes no field and
  returns one field of `self` once, returns that field's type.
- `self`, a parameter and a local are `local`s; another identifier is a
  `name`. A name is local to a function, a `lambda` or a comprehension when
  it binds it anywhere in its body and does not declare it `global`; a name
  an import binds never is. A name being bound outside a function asks for
  no symbol, and neither does one an attribute is read from, unless an
  import binds it.
- `a = b` is an `assign`, holding the annotation as its `type`; `a: T` alone
  is an `other` named `annotated`, holding it too; `a += b` an `assign` of
  `a` and an `op` named `+=` holding `b`; `(a := b)` an `other` named `:=`.
- `if` and `match` are `branch`es, each `elif` an `other` named `elif`, each
  `case` one named `case`; `x if c else y` is a `branch` of `c`, `x` and `y`.
  `for`, `while` and a comprehension are `loop`s; what a `for` assigns each
  turn is an `other` named `=` of its targets, and a comprehension's
  condition one named `if`.
- `with`, `try`, `raise`, `yield`, `await`, `del`, `assert`, `global` and
  the like are `other`s named so; `except` and `finally` are `other`s
  holding their blocks; `x as y` is one named `as`.
- A `def` written in code is a `let` of its name, bound to a `closure`,
  through an `other` named `@` of its decorators when it has some; a `class`
  written in code is an `other` named `class`; a `lambda` is a `closure`.
- A tuple, a list, a set and a dict are `other`s named `tuple`, `list`,
  `set` and `dict`, a dict's entry one named `:`; `x[i]` is an `index`, `a:b`
  an `other` named `:`; `*x` and `**x` `other`s named so; `(x)` one named
  `()`; a keyword argument one named by its keyword and `=`; a string with
  fields to fill one named `str` holding them.

### TypeScript

How the Tree-sitter producer lowers what TypeScript writes:

- A directory with a `package.json` is a `package` def, named by the
  `name` it gives; each directory and file below it is a `module` def, a
  file named without its extension. An import's specifier names a module of
  the workspace as `oxc_resolver` resolves it, with `tsconfig` paths, index
  files and extension aliases. `export { a as b }` exports `a` as `b`;
  `export .. from` re-exports.
- A declaration written in a file, in an `export`, in a `declare`, or
  directly in a namespace's body is a def; one written anywhere else is code
  where it is written. A class, an interface, a type alias, an enum and a
  namespace are `type`s; a function is a `function`; each name a `const`,
  `let` or `var` binds is a `function` when its value is one, and a
  `constant` otherwise. The defs come in this order: the declarations,
  default-exported classes, enum members, fields, constructor fields,
  methods, then default-exported functions.
- A class's fields and methods are `field`s and `function`s `of` it, and so
  is a parameter its constructor makes a field, `constructor(private q: Q)`,
  whose type, default and decorators are the field's. A method takes `this`
  as its receiver unless it is `static`; a getter and a setter carry an
  `other` named `get` or `set` among their `annotations`. An enum's members
  are its `variant`s. A member is `of` the innermost class or enum whose
  text holds it.
- A class's decorators are its `annotations`; the bounds of its generic
  parameters and the interfaces it implements its `bounds`; and its `body`
  is an `other` named `extends` of what it extends, the decorators of its
  members as `other`s named `@`, and what else its body writes. An
  interface's `type` is a `{}` of its members' types, and its `bounds` those
  of its generic parameters and what it extends. A type alias's `type` is
  what it stands for. An enum's `body` is an `assign` for each member given
  a value; a namespace's, its statements.
- A constant's def has a `type` and no `body`. Its value is code where it is
  written, a `let` in the body of its file or its namespace, with the type
  written on it. A function a `const` binds leaves a `let` of its name, with
  only its type.
- `this` and a local are `local`s; another identifier is a `name`. A name is
  local to a function when its parameters or its body bind it anywhere,
  outside the functions written in it; a function written inside sees the
  locals of those around it. A name asks for a symbol where it is called,
  passed to a call, returned, or made with `new`, and, for what a member is
  read from, when an `import * as` binds it. A `field` always asks.
- `new X(a)` is a `call` of an `other` named `new` holding `X`, a `name` of
  the dotted path when it is one. The type arguments of a call are its
  `type`, one named `<>`. A function written in code is a `closure`, its
  `type` a type named `=>` of what it returns and the bounds of its generic
  parameters; a function declared in code is a `let` of its name bound to
  one. A class written in code is an `other` named `class`, its fields
  `assign`s and its methods `let`s of closures; an interface, a type alias,
  an enum and a namespace written in code are `other`s named so, holding
  their types as their `type`.
- `a = b` is an `assign`; `a += b` an `assign` of `a` and an `op` named `+=`
  holding `b`; `x++` an `op` named `++`; `delete x` one named `delete`;
  `typeof x` and `void x` `other`s named so.
- `if`, `switch` and `c ? a : b` are `branch`es, each `case` an `other`
  named `case` or `default`. `for`, `for .. of`, `while` and `do` are
  `loop`s: a `for` of its start, its condition, its step and its body; a
  `for .. of` of what it runs over, what each turn declares (or an `other`
  named `=` of what it assigns), and its body.
- `try`, `catch`, `finally`, `throw`, `await`, `yield`, `break`, `continue`,
  `debugger`, a label and `super` are `other`s named so.
- An object is an `other` named `object`, each entry one named `:` of its
  key and value; an array one named `array`; `...x` one named `...`; `(x)`
  one named `()`; `a, b` one named `,`; a template with fields one named
  `str` holding them; `x as T`, `x satisfies T`, `<T>x` and `f<T>` `other`s
  named `as`, `satisfies`, `<T>` and `<>` with the type as their `type`;
  `x!` one named `!`. A JSX element is an `other` named by its syntax,
  holding the code written in it.

## Encoding

A file of the IR is JSON Lines. The first line is the header, then one line
for each file and one for each def, in order:

```text
{"version":0,"producer":"deslop-please"}
{"file":{"path":"src/lib.rs","lines":12,"module":"p"}}
{"def":{"symbol":"p::f","kind":"function","name":"f","in":"p","file":"src/lib.rs","line":3}}
```

A def, a file, a type and a node are objects with the fields this document
names; `in` and `type` are spelled so. A type's `args` and a node's
`children` are arrays of the same objects, nested as deep as the code is,
so a reader sets no limit on how deep a line nests. A field that is empty,
false or absent is left out. A reader takes the IR only when it is well formed: each
def's symbol is its own, every `in`, `of` and file's `module` names a def of
the right kind, every def's file is one of the workspace's, and each node has
the children its kind gives.

## An example

From `tests/fixtures/field_leak`. A resolved name is written `name → symbol`,
with `…` for `runqueue::queue::ring`.

```rust
pub struct RunQueue {
    pub(crate) items: Vec<u32>,
    pub(crate) head: usize,
    limit: usize,
}

impl RunQueue {
    pub fn full(&self) -> bool {
        self.items.len() - self.head >= self.limit
    }
}
```

```
def …::RunQueue          type      in=…  exported
def …::RunQueue::items   field     of=…::RunQueue  exported  type=Vec<u32>
def …::RunQueue::head    field     of=…::RunQueue  exported  type=usize
def …::RunQueue::limit   field     of=…::RunQueue  type=usize
def …::RunQueue::full    function  in=…  of=…::RunQueue  exported
                         params=[self: &Self, receiver]  type=bool
  block
    op >=
      op -
        call
          field len
            field items → …::RunQueue::items
              local self
        field head → …::RunQueue::head
          local self
      field limit → …::RunQueue::limit
        local self
```

`len` has a name and no symbol: a syntax-only producer does not know what
`Vec` defines.

```rust
pub fn next(queue: &mut RunQueue) -> Option<u32> {
    let task = queue.items.get(queue.head).copied()?;
    queue.head += 1;
    Some(task)
}
```

```
def runqueue::sched::policy::next   function  in=runqueue::sched::policy  exported
                                    params=[queue: &mut RunQueue]  type=Option<u32>
  block
    let task                                              line 12
      other ?
        call
          field copied
            call
              field get
                field items → …::RunQueue::items
                  local queue
              field head → …::RunQueue::head
                local queue
    assign                                                line 13
      field head → …::RunQueue::head
        local queue
      op +=
        lit 1
    call
      name Some
      local task
```

What `field-leak` reads from this, and reports today:

- `items` on line 12 is what a method is called on, and a `Vec` is not a plain
  value: `next` works on it. A leak.
- `head` on line 12 is an argument: its value is read. No leak.
- `head` on line 13 is where an `assign` writes. A leak.
- `limit` is not exported and nothing outside `RunQueue` names it, resolved or
  not: it is kept.
- `full` has a receiver, uses the fields, and holds an `op`, so it is no
  wrapper: `RunQueue` does work of its own.

## What deslop-please works out

The lints read a `Program`, which deslop-please works out from the IR. Each
answer it holds is read from the IR so:

| In the `Program` | From the IR |
|---|---|
| `Tree`, `Node` | the defs of kind `package` and `module`, by `in` |
| `Item` | a def |
| `Item.takes_self` | its first parameter is a receiver |
| `Item.trait_impl` | it has `implements` |
| `Item.holds_nothing` | its type is a marker's, by name |
| `Item.may_escape` | it is `exported`, or a `field` node of its name has no symbol |
| `Reference` | a node or a type with a symbol, in the def that holds it |
| `Reference.copies` | what holds the node: an `assign` writing to it, a `ref`, an `index`, a `field`, a `call` of a method on it, or none of these |
| `Reference.fresh` | the value is a local a `let` bound to a `new`, and a `return` gives it back |
| `Wrapper::Forwarder` | a body that is one `call`, each argument a parameter |
| `Wrapper::Accessor` | a body with no `op`, `branch` or `loop`, that only reads, borrows or writes fields of its receiver |
| `ClockUse` | a `call` of a symbol outside the workspace, in a test def |
| `ClockUse`, a wait of zero | the last argument is a `lit` |
| a clock that starts paused | an annotation |

The tables of method names (`push` changes what it is called on, `clone`
copies it out, `unwrap` only passes a value on) are deslop-please's, by
language. They are looked up by a node's `name`, so they
work on what a producer could not resolve, and by its `symbol` where there is
one.

## Open

- **Symbols outside the workspace.** A producer with a type checker knows where
  a thing is defined (`std::sync::poison::mutex::Mutex`); a syntax-only one
  knows how it is imported (`std::sync::Mutex`). The tables will need both.
- **Patterns.** A pattern's parts are kept, but not which part of the value
  each name takes.
- **Macros.** A syntax-only producer reads a macro's arguments as code when
  they parse as such; what does not parse is read as far as it does.
- **Visibility.** `exported` is one bit. How far a def can be seen
  (`pub(crate)`, a Go package) is not written yet.
