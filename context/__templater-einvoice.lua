-- Knowledge about e-invoices (Factur-X / ZUGFeRD): which file name, relationship
-- and XMP marker a profile needs.

templater = templater or { }

local einvoice = { }
templater.einvoice = einvoice

local namespace = "urn:factur-x:pdfa:CrossIndustryDocument:invoice:1p0#"

local profiles = {
    ["MINIMUM"]   = { name = "factur-x.xml",   relationship = "Data" },
    ["BASIC WL"]  = { name = "factur-x.xml",   relationship = "Data" },
    ["BASIC"]     = { name = "factur-x.xml",   relationship = "Alternative" },
    ["EN 16931"]  = { name = "factur-x.xml",   relationship = "Alternative" },
    ["EXTENDED"]  = { name = "factur-x.xml",   relationship = "Alternative" },
    ["XRECHNUNG"] = { name = "xrechnung.xml",  relationship = "Alternative" },
}

local function property(name, description)
    return string.format([[
<rdf:li rdf:parseType="Resource">
  <pdfaProperty:name>%s</pdfaProperty:name>
  <pdfaProperty:valueType>Text</pdfaProperty:valueType>
  <pdfaProperty:category>external</pdfaProperty:category>
  <pdfaProperty:description>%s</pdfaProperty:description>
</rdf:li>]], name, description)
end

local schema = string.format([[
<rdf:li rdf:parseType="Resource">
  <pdfaSchema:schema>Factur-X PDFA Extension Schema</pdfaSchema:schema>
  <pdfaSchema:namespaceURI>%s</pdfaSchema:namespaceURI>
  <pdfaSchema:prefix>fx</pdfaSchema:prefix>
  <pdfaSchema:property>
    <rdf:Seq>
      %s
      %s
      %s
      %s
    </rdf:Seq>
  </pdfaSchema:property>
</rdf:li>]], namespace,
    property("DocumentFileName", "name of the embedded XML invoice file"),
    property("DocumentType", "INVOICE"),
    property("Version", "The actual version of the Factur-X XML schema"),
    property("ConformanceLevel", "The conformance level of the embedded Factur-X data"))

-- Fills in name, mime_type and relationship of the entry and writes the fx:
-- XMP description in place of `placeholder`.
function einvoice.prepare(entry, placeholder)
    local profile = profiles[entry.einvoice]
    if not profile then
        error(string.format("unknown e-invoice profile %q", entry.einvoice), 0)
    end
    if not (tex.modes["templater:3a"] or tex.modes["templater:3u"] or tex.modes["templater:3b"]) then
        error("e-invoices need PDF/A-3 (pdfa 3a, 3u or 3b), not off", 0)
    end
    entry.name         = profile.name
    entry.mime_type    = "text/xml"
    entry.relationship = profile.relationship
    lpdf.replacexmpinfo(placeholder, string.format([[
<rdf:Description rdf:about="" xmlns:fx="%s">
  <fx:DocumentType>INVOICE</fx:DocumentType>
  <fx:DocumentFileName>%s</fx:DocumentFileName>
  <fx:Version>1.0</fx:Version>
  <fx:ConformanceLevel>%s</fx:ConformanceLevel>
</rdf:Description>]], namespace, profile.name, entry.einvoice))
    lpdf.injectxmpinfo("xml://rdf:RDF/rdf:Description/pdfaExtension:schemas/rdf:Bag", schema)
end
