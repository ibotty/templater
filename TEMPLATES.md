# Templating

The templating is done using [minijinja](https://docs.rs/minijinja/latest/minijinja/).


## Special variables

The following special variables are set by default to be used in templates.

* `__assets_path` points to the assets that in the server are expected in `/etc/templater/assets`.
* `__templatet_path` points to the template files.  Note, that it is rarely neccessary to use it.  Jinja partials don't need to use this path..


## Number handling

With minijinja 3, amounts behave differently from earlier versions:

* `round` rounds half to even.
* Floor division (`//`) and modulo (`%`) follow Jinja2.

## Attachments

Templates need nothing to embed API attachments (see the README). Do not use
`\attachment` together with them. File names starting with `__templater` or
`__attachment-` are reserved. The visible invoice must match the e-invoice
XML.
