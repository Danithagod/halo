# Release plan

A page is **formatted** while you read it. Press `e` to write, `Esc` to read again, and see
[the README](../../README.md) for the rest.

## To do

- [x] Panes keep running when the window closes
- [ ] Notes with boxes to tick
  - [x] Tables and code
  - [ ] Diagrams
- [ ] Ship it

## How a key travels

```mermaid
flowchart LR
  Key[Key press] --> Map{Bound?}
  Map -->|yes| Action[Run the action]
  Map -->|no| Shell[Send to the shell]
  Shell --> Screen[Draw the output]
```

| Step   | Time  | Owner |
|--------|------:|-------|
| Input  |  1 ms | Halo  |
| Shell  |  4 ms | pwsh  |

> Nothing here may slow typing down.

```rust
fn main() {
    println!("hello");
}
```
