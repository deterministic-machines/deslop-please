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
| `globs` | what lies outside the workspace and gives the file every name it holds, as its language names it: `java.time` for `import java.time.*`. A producer may leave it empty |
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

In Swift, a name outside the workspace is written through its file's named or
namespace imports (`import func Darwin.sleep` then `sleep(1)` is
`Darwin.sleep`), as written when it is a capitalized multi-segment path
(`Task.sleep`, `Date.now`), or as written when an unimported single-segment
name is called (`sleep(1)`, `CFAbsoluteTimeGetCurrent()`). It writes none for
`self`, `Self`, `super`, leading-dot names (`.zero`), packages or definitions
of the workspace, or unresolved non-callee names.

In Java and Kotlin, a name outside the workspace is written as the dotted
path its first segment is imported from, then the rest: `import
java.time.Instant;` then `Instant.now()` is `java.time.Instant.now`. A path
of more than one segment that no import gives is written as it is:
`Thread.sleep`, `System.currentTimeMillis`, and `Instant.now` after `import
java.time.*`. So is a called name of one segment that no import gives, in a
file with a star import of a package outside the workspace: `delay(100)`
after `import kotlinx.coroutines.*` is `delay`. Each such star import is one
of the file's `globs`, which say where a name written as it is may come
from: `java.time.Instant.now` is `Instant.now` read through `java.time`. It
writes none for a path into a package of the workspace.

In C#, a name outside the workspace is written as the path an alias gives its
first segment, then the rest, or as it is written when it has more than one
segment: `Task.Delay`, `System.DateTime.UtcNow`, and `Clock.Now` after `using
Clock = System.DateTimeOffset;` is `System.DateTimeOffset.Now`. It writes none
for a path into a namespace or a type of the workspace.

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
| `constructor` | for a function: it makes a new value of the type it is written for, which its receiver, if it has one, is while it runs |
| `implements` | for an `impl` block, and for what is written in one: the trait or interface it is written to satisfy, as a type |
| `type` | a field's or constant's type; a function's return type; the type an `impl` block is for; what a type alias stands for |
| `params` | a function's parameters in order, each with a `name`, its written `type`, and a `default` node for a value a call can leave out. A receiver is first and has `receiver` set. `passing` gives how the parameter receives its value when known |
| `instances` | how instances of a type are represented, using the values of a type's `sharing` |
| `bounds` | the types its generic parameters, its bounds and its `where` clause name, the supertypes a type is written to extend, and the exceptions a function is written to throw |
| `annotations` | the attributes or decorators written on it, each a node |
| `body` | what is written in it and in no def inside it, as a node |

A parameter's `passing` is `owned` for a value the function receives as its
own, `copy` for a copy of the caller's value, `pointer` for a pointer to
storage, `object` for a reference to an object, or `shared_borrow` or
`mutable_borrow` for a borrow. Leave it out when it is unknown.

`in` and `of` are two different parents. A Rust `impl` block and a Go method
can be written away from their type: `in` says where the text is, `of` says
what it belongs to.

Every def may have a body, not only a function: a constant's is its value; a
module's, an `impl` block's or a trait's is the macros written among its
items. A def with no `body` was not read; one with an empty `block` was read
and holds nothing.

## Type

A type has a `name`, a `symbol` when the producer is sure, the `args` it
is applied to, and its `line`. The name is still written as in the source.
For example, `Option<Arc<Queue>>` names `Option` applied to `Arc` applied
to `Queue`.

When the producer knows how the type is built, `form` gives the
constructor. The constructor has one spelling even when the type's
`name` is written differently.

| Form | Args |
|---|---|
| `reference`, `mutable_reference` | the referred-to type, and any lifetime written before it |
| `pointer` | the pointed-to type |
| `array`, `slice` | the element, then any names in the length |
| `tuple`, `results` | the elements, or the values returned together |
| `union`, `intersection` | the alternatives or the intersected types |
| `optional` | the type of the value that may be present |
| `projection` | the type being indexed, then the key type |
| `map` | the key, then the value |
| `channel` | the element |
| `lifetime` | none |

A type's `sharing` describes what a copy of its value shares with the
original. A `handle` carries access to storage, as a pointer or slice
descriptor does. An `object` value holds a reference to an object with
its own identity. A `constant` is one of the values its type makes once,
which every holder shares and none keeps. A def's `instances` of
`constant` hold however a type that names the def is written. A type
that queries the type of an expression may have a `query` node holding
that expression.

`form`, `sharing` and `query` are optional. A type with a name and no
other information is valid. The name and symbol still follow the same
rules. A constructor the language does not give a name of its own has
the written spelling as its name and no symbol. Leave out representation
facts the producer cannot establish.

## Node

A body is a tree of nodes. A node's children are what it is made from, so what
runs first is deepest.

| Field | Meaning |
|---|---|
| `kind` | one of the kinds below |
| `line` | where it is written |
| `name` | the text the source writes for it: an identifier, a path, an operator, a literal |
| `symbol` | what `name` stands for, when the producer is sure |
| `qualifier` | on a name used to qualify a member, `import` for an imported name or `namespace` for a namespace import |
| `type` | the type written on a binding, write, declaration or assertion, the type arguments of a call, the return type of a closure, or the types a node carries |
| `children` | its parts, in the order the kind gives |

### Kinds

| Kind | Is | `name` | Children |
|---|---|---|---|
| `name` | a def named by its path | the path | the types written in the path: `Vec::<u32>::new` holds `u32` |
| `local` | a local, a parameter or the receiver | its name | none |
| `lit` | a literal, including a string with expressions to fill | its text or the string operator | the expressions or string parts, if any |
| `field` | a member of a value: a field, or a method named to be called | the member | the value |
| `index` | an element or subrange of a value | the slicing operator when written | the value, then the index or the bounds written |
| `call` | a call | | what is called, then the arguments |
| `new` | a value made by naming its type and its fields | the type | an `init` for each field given; an `other` named `..` for a value the rest is taken from |
| `init` | one field of a `new` | the field | its value |
| `assign` | a write, a declaration of a place, or a removal | the removal operator for a removal | the place, then the value when given |
| `group` | places or values supplied together | | the parts |
| `ref` | a borrow | `&` or `&mut` | the place |
| `address` | a writable address taken | the address operator | the place |
| `deref` | access through a reference or pointer | the dereference operator | the value dereferenced |
| `propagate` | a value taken on success, or an error returned to the caller | the propagation operator | the result |
| `await` | a value obtained by waiting for its computation | the await operator | the awaited value |
| `view` | a type assertion that leaves the runtime value unchanged | the assertion operator | the value |
| `spread` | a value expanded into arguments or elements | the expansion operator | the value |
| `let` | a local bound | its name | its value, if it is given one |
| `bind` | a binding pattern | | the value if given, then a `group` of the pattern's parts |
| `return` | a return | | the value, if any |
| `block` | parts that run in order, in one scope | | the parts |
| `branch` | parts of which one runs | | what is tested, then each arm |
| `loop` | parts that run any number of times | | what it runs over, what each turn binds, then its body |
| `closure` | a function written in place | | a `let` for each parameter, then its body |
| `op` | something worked out from its parts: an operator, a comparison, a macro | the operator or macro | its parts |
| `other` | anything outside the vocabulary | what the source calls it | its parts |

A method call is a `call` whose first child is a `field`: `q.push(x)` is

```
call
  field push
    local q
  local x
```

Grouping parentheses add no node. An assignment to several places has
a `group` for its target. An assignment that also works out the new
value has an `op` in its value position. A declaration without a value
and a removal have only the place. An assignment in a loop can omit the
value when the loop supplies it.

A `let` binds one name. A more complex pattern is a `bind` with a
`let` for each name it binds. An arm of a `branch` that tests a pattern
is an `other` named `arm` holding the pattern, guard and arm value.

`op`, `branch` and `loop` say the code works something out. `other`
only holds its parts.

### Rust

- Paths use `::`. `self` and names a parameter or a pattern binds are
  `local` nodes. A method's receiver tells how it takes `self`.
- `&x` and `&mut x` borrow, `*x` dereferences, `x?` propagates and
  `x.await` awaits. `for` holds the collection, its binding and its body.
- `&` and `&mut` are reference forms. `*const` and `*mut` use the
  pointer form. `[]` has the slice or array form, and `()` the tuple
  form. Other constructors include `fn`, `impl`, `dyn`, `+`, `as`,
  `!` and `for`. A written lifetime is a type argument with form `lifetime`.
- A macro is an `op` with its `!`, holding the arguments that parse as
  code. `vec!` builds a value and is an `other`. A method's turbofish
  holds the member and its types. A struct literal is a `new`.
- A struct pattern borrows each field it names, `&mut` when written
  `ref mut` and `&` otherwise, before what the field binds. The field is
  one of the value the pattern takes apart when that value is a variable,
  borrowed or dereferenced: `let Self { items, .. } = self` reads
  `self.items`. Otherwise it is one of the type the pattern names.
- An attribute holds its path, arguments or value as written. Conditional
  compilation leaves out inactive code. A trait's `impl` and its members
  carry the implemented type.

### Go

- A module from `go.mod` is a `package`. Directories with Go code are its
  modules. A method is in an `impl` for its receiver's type. An embedded
  field is named for the last part of its type.
- A receiver is a `local` whose name is the receiver parameter. A selector
  is a `field`. `&x` takes a writable address and `*x` dereferences.
  `x[i:j]` is an `index` named `[:]` holding `x`, `i` and `j`.
  `T{..}` is a `new` when it names a type. `new(T)` is a call.
- `a, b := f()` is a `bind` with one value and two bindings. `a, b = x, y`
  uses a `group` for each side. `++` and `--` work out the value an
  assignment writes. A range loop has `let` nodes for new names or an
  `assign` for existing places. A variadic argument expands with `spread`.
  `go` and `defer` are operations that start or arrange a call.
- A pointer, slice, map or channel carries a handle. An array keeps its
  element and any names written in its length. Several return values have
  form `results`. Function parameters grouped as a type use `tuple`.
- A named type's underlying type, when it is neither a struct nor an
  interface, is one of its bounds. Imports use the last package segment
  before any major version suffix. A dot import brings in the exports.

### Python

- The top levels of an import root are packages. Below them, directories and
  files are modules. A package's `__init__.py` is its directory and can
  re-export imports.
- A class or function in a module or a class body is a def. A class holds
  its bases as bounds. A local function is a closure bound by a `let`.
  A method can declare `self` as its receiver. A method `__init__` with
  that receiver is a `constructor`. A module assignment can define a
  constant.
  Class assignments and assignments to `self.x` can define fields.
- A field's annotation gives its type. A parameter or a first value can
  supply the type when the annotation is absent. A method with one return
  of a receiver field and no field writes can use that field's type as its
  return type. Annotations of object types describe shared object values.
  A `|` annotation has form `union`.
- Assignment patterns use groups of targets. An annotation alone is an
  `assign` with only the place. A named expression is an `op` holding
  its `assign`. A `for` writes its target each turn. `del` is an
  `assign` named `del` with a group of targets and no value.
- A subscript is an `index`. A slice used as a subscript is an `other`
  named `:` holding its bounds. An f-string with expressions to fill is
  a `lit` named `str` holding the expressions.
- `with`, `try`, `raise` and `yield` are operations. `await` holds
  the value waited for. A comprehension is a loop.

### TypeScript

- A directory with a `package.json` is a `package`. Directories and files
  below it are modules. Imports use the module resolver, including
  `tsconfig` paths and extension aliases.
- Top-level declarations and declarations directly in a namespace become
  defs. An initializer of a constant is code in its file or namespace
  body. Class fields, methods and constructor parameter fields belong to
  the class. Methods can have an object receiver. A class's `constructor`
  takes `this` and is a `constructor`. Enums have variants.
- A name used as the base of a member through `import * as` is a namespace
  qualifier. `new X(a)` is a call of a constructor. A closure carries its
  written return type and bounds. A call can carry its type arguments.
- A template literal with substitutions is a `lit` named `str` holding
  the expressions.
- A write through destructuring has a group of targets. `for .. of` binds
  new names or writes existing places. `delete` is an `op` that gives
  back whether it succeeded. It holds an `assign` named `delete` with
  only the place. `try`, `throw` and `yield` are operations.
  `as`, `satisfies`, angle-bracket assertions and non-null assertions
  leave the runtime value unchanged and lower to `view`.
- Array, tuple, union, intersection, optional and indexed access types
  give their forms. Arrays and tuples are objects. A class's instances
  are objects. A `typeof` type carries the expression it queries.

### Swift

- Each target declared in `Package.swift` (or an Xcode project's source
  tree) is a `package`. Subdirectories inside a target are `module`s, and
  all `.swift` files directly in one directory share that module. Non-private
  top-level declarations are visible across the target without `import`.
- `struct`, `class`, `actor`, `enum`, `protocol`, `typealias` and
  `associatedtype` become `type` defs; `class` and `actor` instances are
  objects. Nested types belong to their enclosing type. `extension` blocks
  become `impl` defs whose members attach to the extended type.
- Stored instance properties are `field` defs, `exported` unless `private`
  or `fileprivate`. Computed properties and subscripts are `function` defs
  with a `self` receiver (and setter parameter when present). Initializers
  (`init`) return `Self` without a receiver and are `constructor`s. `static` and `class` properties
  are `constant` defs.
- Implicit `self` member accesses inside instance methods, computed
  properties and initializers materialize as `field` nodes on `local self`.
  Receiver passing is `object` for classes and actors, `copy` for structs
  and enums, `mutable_borrow` for `mutating` methods, and omitted for
  non-mutating extension and protocol members.
- Interpolated strings lower to a `lit` named `str` holding their
  expressions. `try`, `!` and `?` propagate; `await` awaits; `&x` takes a
  writable address; `as` lowers to `view`; `as?`, `as!`, `is`, `throw` and
  `do`/`catch` lower to `op`; compound assignments wrap their value in `op`.
- Optionals (`?`), arrays (`[]`), dictionaries (`[:]`), tuples (`()`) and
  protocol compositions (`&`) give their forms; `some`, `any`, `fn` and
  `Type` name opaque, existential, function and metatype constructors.

### Java and Kotlin

- A directory with a `pom.xml`, a `build.gradle` or a `build.gradle.kts`
  is a `package`, named by its Maven `artifactId`, its Gradle
  `rootProject.name`, or its directory. The segments of the packages its
  files declare are its modules, wherever the files are: `package
  com.example.queue` is in `com`, `example`, `queue`. Java and Kotlin files
  of one build share its modules. A build file in another build's `src`,
  a test's sample project, is no build. A source set named `test…` or
  `…Test`, and a `test` or `tests` directory, hold test code.
- Classes, interfaces, enums, records, objects and Kotlin type aliases are
  types. A type declared in another sits under it, and code names it
  `Outer.Inner`. A type holds its fields, constants, methods and enum
  constants, and its body is what its initializers, initializer blocks and
  enum constants' arguments run. A `static final` field, an interface's
  field, a `const`, and a `val` of a companion or an object are constants.
  A Kotlin top-level function belongs to its module, and a top-level
  property is a constant of it, as a module's variable is. Java's `public`
  and `protected`, an interface's members, and in Kotlin what is neither
  `private` nor `internal` are exported, when what they are in is.
  An `expect` declaration is left out for its `actual` ones.
- A record has an accessor for each component it does not write itself,
  and Lombok's `@Getter`, `@Setter`, `@Data` and `@Value` give a class
  `getX` (`isX` for a `boolean`) and `setX` for its fields that are not
  static, a setter only for one that is not final. Each is a function
  that takes `this` and returns or writes the field.
- An import names the longest start of its path that is a module of the
  workspace. What follows is a class there and its members:
  `import static a.Queue.LIMIT`, `import a.Queue.Inner`, and in Kotlin
  `import a.Channel.Factory.CONFLATED` through a named companion.
  A file's imports are its own, not its module's, and a simple name is
  read in the languages' order: what the file imports alone, then what
  its module declares, then what its star imports bring in. A name the
  file imports alone from outside the workspace names nothing of it.
- An instance method and a constructor take `this` as an object receiver;
  a constructor is named `<init>` and is a `constructor`. A Kotlin
  property with a getter, or one an interface declares with no value, is a
  function that takes `this`; its initializer and its setter run in the
  type's body. A `val` or `var` of a Kotlin primary constructor is a field.
  An extension function's first parameter is `this`, of the type it
  extends, and is no receiver.
  A context parameter, which no call writes, is a local of the body. A
  method marked `@Override` or `override` implements what its class
  extends and implements.
- What a type extends and implements, and what a Java method's `throws`
  names, are its bounds. A Kotlin superclass written with a constructor
  call is named by the call, and its bound asks only for its type
  arguments.
- A member written without `this.` is a `field` of `local this`, or of the
  `name` of its class when it is static or the class is one around the
  code's own. A name the class does not declare is resolved by binding
  first on the type of `this`, with what that type extends and implements,
  turning an inherited field or method—or one of the type a Kotlin
  extension extends—into a `field` of `local this`. A call of a name that
  several functions of a class, or of a package for one receiver, share
  names the one that takes as many arguments: a parameter with a default
  may be left out, and `Item...` or `vararg` takes any number. When more
  than one does, or none, or the name is not called (`Key::of`), it names
  none, since their types would choose. `new X(a)` is a call of an
  `other` named `new` holding `X`; in Kotlin `X(a)` calls `X`. A class
  written in code, an anonymous one or an object literal, is an `other`
  named `class` holding a closure for each method. A lambda with no
  parameters binds `it`.
- A Kotlin lambda is a scope of its own. One passed to `apply`, `run` or
  `with(x)`, to a function of the workspace whose parameter is
  `T.() -> R`, or held by a local of that type, has a receiver, which is
  its `this`. Lowering leaves an instance member written alone in a lambda
  a name, and binding reads it first as a member of that receiver, then of
  each receiver around it out to the class; past a receiver of unknown
  type it names nothing, since that receiver may have it. One it may not
  see names nothing when a receiver around has the name too. A member of a
  receiver around the innermost is a `field` of a `local this` carrying
  that receiver's type, as `this@Queue` carries `Queue` and `this@f`, of
  an extension `f`, the type `f` extends; `this@` a lambda's label is a
  `local` of that whole name, which nothing declares. `let`, `also`,
  `takeIf` and `takeUnless` pass what they are called on as the lambda's
  parameter, and a function of the workspace what the type of its
  parameter says; a parameter of any other lambda is of no known type. A
  function type is `fn` of its parameters' types, then the type it
  returns; `A.(B) -> C` has a type named `this` of `A` first.
- A cast and Kotlin's `as` and `!!` are views. `instanceof` and `is` are
  operations; a pattern binds a `let`. `switch` and `when` are branches of
  `other`s named `case` and `default`. `try`, `throw`, `yield`, `assert`
  and `synchronized` are operations. `x++` and `x += 1` work out the value
  an assignment writes.
- An array is an object of form `array`; a nullable Kotlin type has form
  `optional`. A class's instances and every type that is not a primitive
  (`int`, Kotlin's `Int`) are objects. An enum's instances and a Kotlin
  `object` are constants.
- A Kotlin property with no type written has the type its value says: a
  literal's, what a call of a capitalized name or a collection builder of
  the standard library makes, or what a Kotlin function of the workspace is
  written to return, when the function is not overloaded and its type names
  no type parameter. A returned type names nothing, as the property's file
  does not write it. A value after `by` is a delegate and gives no type.

### C++

- A package records `cpp` as its language. Directories own the files and
  form the module tree. Namespace and class names qualify declarations with
  `::`.
- Matching a method declaration to an out-of-line definition produces one
  function. Its `file` and `line` point to the definition, and its `of`
  names the class. An instance method has a receiver named `this`.
- A literal quoted include makes declarations in the reachable header files
  available for lookup. A reference carries a workspace symbol when lookup
  finds one target. Ambiguous calls keep their syntax without a target.
- A lambda is a `closure` with bindings for its explicit captures and
  named parameters, followed by its body. Capture initializers resolve in
  the enclosing scope. Both prefix and postfix `++` and `--` write their
  operand.
- A function pointer has form `pointer`. Its pointee is `fn` with two
  arguments, the tuple of parameter types and the return type.

### C#

- A directory with a `.csproj` is a `package`, named by that file. The
  segments of the namespaces its files declare are its modules, wherever the
  files are, past the project's root namespace: in the project `Shop.Core`,
  `namespace Shop.Core.Queue` is the module `Queue`. Files that a tool wrote
  are left out.
- Classes, structs, records, interfaces, enums, unions and delegates are
  types. The parts of a `partial` type are one def, written where the part in
  the file named for it is; what another part extends or runs has that line.
  `Result` and `Result<T>` are two types. `public` and `protected`, and an
  interface's members, are exported, when what they are in is.
- A property that only stores a value is a field. One with code of its own, or
  one an interface or an abstract class declares, is a function that takes
  `this`, its getter's code before its setter's, with a parameter `value` when
  it has a setter. So is an event, which other types only add handlers to.
  An indexer is a function named `this[]`. What is `const`, or static and never
  written again, is a constant.
- A constructor is named `<init>`, and calls `base` or `this` first when it
  says so. The parameters of a primary constructor are fields, a record's
  exported ones. What a static constructor runs is the type's body, and the
  statements at the top of a program are their file's.
- A method written `override` or for an interface it names implements that.
  One that has the name of a member of an interface of the workspace, which
  its type implements, implements it too.
- An extension method's first parameter is what it is called on, and is no
  receiver; the functions of an `extension` block take the block's. A call
  names one by what its value holds. When that is unknown, it names the only
  extension of the name in scope, unless a type of the workspace has a member
  of that name.
- A name is looked up in the types around the code and what they extend, then
  in the namespaces around it, the innermost first, then through the file's
  and the project's `using`s, in the projects that its own refers to. A member
  of the code's own type written alone is a `field` of `local this`.
- A sequence is not its element: `List<Queue>` gives a `Queue` to `foreach`,
  an index, `First()`, and the lambda of `Where`, and its `Count` is its own.
  A dictionary gives its values, a `Task` what it is awaited for, a tuple and
  a record their parts.
- `new Queue { Limit = 2 }` is a `new` of an `init` for each member. With
  arguments it is an `other` named `new` holding the call and then the
  `init`s, as `with` holds its value and then them. `new()` makes the type
  its declaration, or the function that returns it, writes.
- `a?.b` is a `field` of `a`, and `x!` is `x`. A cast and `as` are views. `ref x`
  and `out x` take an address, and `out var x` is a `let`. A pattern binds a
  `let` for each name and holds a `field` for each member it reads. A query is
  a `loop` named `query`, and a local function a closure bound by a `let`.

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
`children` are arrays of the same objects, nested as deep as the code is.
A line nests at most 8,192 brackets deep, which is code about four thousand
deep; a reader refuses a deeper one. A field that is empty, false or absent
is left out. Unknown optional type forms, qualifier values,
passing modes and representations give no information. The IR is well
formed when each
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
      propagate ?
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
| `Item.constructor` | it is a `constructor` |
| `Item.trait_impl` | it has `implements` |
| `Item.holds_nothing` | its type is a marker's, by name |
| `Item.may_escape` | it is `exported`, or a `field` node of its name has no symbol |
| `Reference` | a node or a type with a symbol, in the def that holds it |
| `Reference.copies` | what holds the node, and what copying, borrowing or calling on a value of its type can reach |
| `Reference.fresh` | the value is a local a `let` bound to a `new`, and a `return` gives it back |
| `Wrapper::Forwarder` | a single call or returned call to a workspace function, with only parameters or the receiver as arguments |
| `Wrapper::Accessor` | a method that computes nothing and uses only whole fields of its receiver. It reads those fields or stores parameters in them. Its signature, when typed, names what each field hands out or takes in |
| `ClockUse` | a `call` of a symbol outside the workspace, in a test def |
| `ClockUse`, a wait of zero | the last argument is a `lit` |
| a clock that starts paused | an annotation |

A body computes if it has an `op`, `branch`, `loop` or a call that does
more than pass a value on. A call of a parameter passes a value on. Code
in closures counts as part of the body.

The receiver and return type say whether an accessor hands out a copy or
lends a field. A shared borrow with no write or writable loan lends to
read.

The tables of method names (`push` changes what it is called on, `clone`
copies it out, `unwrap` only passes a value on) are deslop-please's, by
language. The tables also name calls that overwrite and types that hold or
lend values. A name in a table works even when the producer could not
resolve it.

## Open

- **Symbols outside the workspace.** A producer with a type checker knows where
  a thing is defined (`std::sync::poison::mutex::Mutex`); a syntax-only one
  knows how it is imported (`std::sync::Mutex`). The tables will need both.
- **Patterns.** A pattern's parts are kept, but not which part of the value
  each name takes, except the fields a Rust struct pattern names.
- **Macros.** A syntax-only producer reads a macro's arguments as code when
  they parse as such; what does not parse is read as far as it does.
- **Visibility.** `exported` is one bit. How far a def can be seen
  (`pub(crate)`, a Go package) is not written yet.
