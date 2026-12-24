# AETHER for VS Code

Colors for `.ae` files and for ` ```aether ` blocks in Markdown, a file icon, and brackets, comments and indentation while typing.

The file icon is shown by icon themes that let languages bring their own, like Seti, the one that VS Code starts with.

## Changing it

`make-grammar.py` writes the files in `syntaxes/`. When the language gets a new keyword, add it there. Then:

```sh
python3 make-grammar.py
python3 package.py
code --install-extension aether.vsix --force
```
