TEMPLATER ?= cargo run --
VERAPDF ?= verapdf
MUSTANG ?= java -jar Mustang-CLI.jar
CHECK_JSONSCHEMA ?= uvx check-jsonschema

PDFA_LEVELS = 3a 3u 3b

.PHONY: test
test: test-schema test-pdfa test-zugferd

.PHONY: test-pdfa
test-pdfa:
	mkdir -p target/pdfa
	@for l in $(PDFA_LEVELS); do \
	  $(TEMPLATER) -t templates/pdfa-sample.mkiv -i examples/pdfa-sample.json \
	    --pdfa $$l -o target/pdfa/$$l.pdf || exit 1; \
	  $(VERAPDF) --flavour $$l target/pdfa/$$l.pdf || exit 1; \
	done

.PHONY: test-zugferd
test-zugferd:
	mkdir -p target/zugferd
	$(TEMPLATER) -t templates/pdfa-sample.mkiv -i examples/pdfa-sample.json \
	  --einvoice-xml examples/pdfa-sample-invoice.xml --einvoice-profile "EN 16931" \
	  -o target/zugferd/invoice.pdf
	$(MUSTANG) --action validate --source target/zugferd/invoice.pdf

.PHONY: test-schema
test-schema:
	$(CHECK_JSONSCHEMA) --check-metaschema render-job.schema.json
	$(CHECK_JSONSCHEMA) --schemafile render-job.schema.json \
	  examples/render-to-s3.json examples/render-einvoice.json
	@for f in examples/invalid/*.json; do \
	  ! $(CHECK_JSONSCHEMA) --schemafile render-job.schema.json $$f >/dev/null \
	    || { echo "$$f should be rejected"; exit 1; }; \
	done
