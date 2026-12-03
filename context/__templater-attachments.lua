-- Embeds the files listed in __templater-attachments.json (written by
-- templater). Run from \everystoptext, before the XMP packet is flushed.

templater = templater or { }

local attachments = { }
templater.attachments = attachments

local pdfconstant   = lpdf.constant
local pdfdictionary = lpdf.dictionary
local pdfarray      = lpdf.array
local pdfreference  = lpdf.reference
local pdfstring     = lpdf.string
local pdfunicode    = lpdf.unicode

local manifest = "__templater-attachments.json"

-- the lpdf-xmp.lua template leaves this element behind
local placeholder = "xml://rdf:RDF/user-placeholder"

local function fail(fmt, ...)
    local message = "templater: " .. string.format(fmt, ...)
    logs.report("templater", "%s", message)
    io.stderr:write(message, "\n")
    os.exit(1)
end

local function embed(entry)
    local data = io.loaddata(entry.path)
    if not data then
        fail("attachment file %s is missing", entry.path)
    end
    local stream = lpdf.flushstreamobject(data, pdfdictionary {
        Type    = pdfconstant("EmbeddedFile"),
        Subtype = pdfconstant(entry.mime_type),
        Params  = pdfdictionary {
            Size    = #data,
            ModDate = pdfstring(lpdf.pdftimestamp(os.time())),
        },
    })
    return pdfreference(lpdf.flushobject(pdfdictionary {
        Type           = pdfconstant("Filespec"),
        F              = pdfstring(entry.name),
        UF             = pdfunicode(entry.name),
        EF             = pdfdictionary { F = pdfreference(stream) },
        AFRelationship = pdfconstant(entry.relationship),
    }))
end

function attachments.start()
    local entries = lfs.isfile(manifest) and utilities.json.load(manifest)
    local einvoice = false
    local embedded = { }
    for _, entry in ipairs(entries or { }) do
        if entry.einvoice then
            einvoice = true
            local ok, err = pcall(templater.einvoice.prepare, entry, placeholder)
            if not ok then
                fail("%s", err)
            end
        end
        if embedded[entry.name] then
            fail("duplicate attachment name %s", entry.name)
        end
        embedded[entry.name] = embed(entry)
    end
    if not einvoice then
        lpdf.replacexmpinfo(placeholder, "")
    end
    lpdf.registerdocumentfinalizer(function()
        local names, files = pdfarray { }, pdfarray { }
        for _, name in ipairs(table.sortedkeys(embedded)) do
            names[#names+1] = pdfstring(name)
            names[#names+1] = embedded[name]
            files[#files+1] = embedded[name]
        end
        if #files > 0 then
            lpdf.addtonames("EmbeddedFiles", pdfdictionary { Names = names })
            lpdf.addtocatalog("AF", files)
        end
    end, 2, "templater attachments")
end
