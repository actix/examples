# Multipart File Upload

Uploads files with the Actix Web multipart form extractor.

## Usage

```sh
cd forms/multipart
cargo run
```

Open <http://localhost:8080> in your browser and upload one or more files. The
form also includes an optional `pub_time` text field. The handler checks
`form.files.is_empty()` to detect missing file parts and reads
`form.pub_time` as `Option<Text<String>>`.

You can submit the same fields with `curl`:

```sh
curl -X POST http://localhost:8080/ \
  -F 'pub_time=2026-12-06 12:00' \
  -F 'file=@/path/to/first-file' \
  -F 'file=@/path/to/second-file'
```

Omit both `file` parts to exercise the no-file case, or omit `pub_time` to
exercise the optional text field.

## Result

The files are saved in `forms/multipart/tmp`; saved file paths and the
publication time are logged.

This example uses `unwrap` for file persistence and can panic if a file cannot be saved.
