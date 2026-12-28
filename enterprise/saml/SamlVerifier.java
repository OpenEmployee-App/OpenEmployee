import java.io.*;
import java.nio.charset.StandardCharsets;
import java.security.cert.CertificateFactory;
import java.security.cert.X509Certificate;
import java.security.interfaces.RSAPublicKey;
import java.time.Instant;
import java.util.*;
import javax.xml.XMLConstants;
import javax.xml.crypto.dsig.*;
import javax.xml.crypto.dsig.dom.DOMValidateContext;
import javax.xml.parsers.DocumentBuilderFactory;
import org.w3c.dom.*;

// Enterprise SAML browser profile. The JDK XMLDSig provider performs signature,
// canonicalization, transform and digest verification. The caller receives only
// claims from the same validated DOM element, never XML to parse a second time.
public final class SamlVerifier {
    private static final String PROTOCOL = "urn:oasis:names:tc:SAML:2.0:protocol";
    private static final String SAML = "urn:oasis:names:tc:SAML:2.0:assertion";
    private static final String DS = XMLSignature.XMLNS;
    private static final String BEARER = "urn:oasis:names:tc:SAML:2.0:cm:bearer";
    private static final String PERSISTENT = "urn:oasis:names:tc:SAML:2.0:nameid-format:persistent";

    private static void require(boolean valid) {
        if (!valid) throw new IllegalArgumentException();
    }

    private static Element parse(byte[] xml) throws Exception {
        require(xml.length > 0 && xml.length <= 131072);
        var factory = DocumentBuilderFactory.newDefaultNSInstance();
        factory.setXIncludeAware(false);
        factory.setExpandEntityReferences(false);
        factory.setFeature(XMLConstants.FEATURE_SECURE_PROCESSING, true);
        factory.setFeature("http://apache.org/xml/features/disallow-doctype-decl", true);
        factory.setAttribute(XMLConstants.ACCESS_EXTERNAL_DTD, "");
        factory.setAttribute(XMLConstants.ACCESS_EXTERNAL_SCHEMA, "");
        factory.setAttribute("http://www.oracle.com/xml/jaxp/properties/maxElementDepth", 48);
        var document = factory.newDocumentBuilder().parse(new ByteArrayInputStream(xml));
        var root = document.getDocumentElement();
        require(is(root, PROTOCOL, "Response"));
        require(document.getElementsByTagNameNS(PROTOCOL, "Response").getLength() == 1);
        require(document.getElementsByTagNameNS(SAML, "Assertion").getLength() == 1);
        require(document.getElementsByTagNameNS(SAML, "EncryptedAssertion").getLength() == 0);
        var ids = new HashSet<String>();
        var nodes = document.getElementsByTagName("*");
        require(nodes.getLength() <= 1024);
        for (int i = 0; i < nodes.getLength(); i++) {
            var node = (Element) nodes.item(i);
            var attributes = node.getAttributes();
            for (int j = 0; j < attributes.getLength(); j++) {
                var attr = (Attr) attributes.item(j);
                if (attr.isId() || "id".equalsIgnoreCase(attr.getLocalName())) {
                    require(ids.add(attr.getValue()));
                }
            }
        }
        return root;
    }

    private static boolean is(Element element, String ns, String name) {
        return ns.equals(element.getNamespaceURI()) && name.equals(element.getLocalName());
    }

    private static Element optional(Element parent, String ns, String name) {
        Element found = null;
        for (var node = parent.getFirstChild(); node != null; node = node.getNextSibling()) {
            if (node instanceof Element child && is(child, ns, name)) {
                require(found == null);
                found = child;
            }
        }
        return found;
    }

    private static Element one(Element parent, String ns, String name) {
        return Objects.requireNonNull(optional(parent, ns, name));
    }

    private static String text(Element element) {
        var child = element.getFirstChild();
        require(child != null && child.getNodeType() == Node.TEXT_NODE && child.getNextSibling() == null);
        return child.getNodeValue();
    }

    private static String id(Element element) {
        String id = element.getAttribute("ID");
        require(id.matches("[A-Za-z_][A-Za-z0-9_.-]{0,255}"));
        return id;
    }

    private static void verify(Element signed, Element signature, X509Certificate signer) throws Exception {
        var context = new DOMValidateContext(signer.getPublicKey(), signature);
        context.setProperty("org.jcp.xml.dsig.secureValidation", Boolean.TRUE);
        context.setIdAttributeNS(signed, null, "ID");
        String expected = "#" + id(signed);
        var factory = XMLSignatureFactory.getInstance("DOM");
        var local = factory.getURIDereferencer();
        context.setURIDereferencer((uri, ctx) -> {
            require(expected.equals(uri.getURI()));
            return local.dereference(uri, ctx);
        });
        var value = factory.unmarshalXMLSignature(context);
        var info = value.getSignedInfo();
        require(value.getObjects().isEmpty());
        require(SignatureMethod.RSA_SHA256.equals(info.getSignatureMethod().getAlgorithm()));
        require(CanonicalizationMethod.EXCLUSIVE.equals(info.getCanonicalizationMethod().getAlgorithm()));
        require(info.getReferences().size() == 1);
        var reference = info.getReferences().get(0);
        require(expected.equals(reference.getURI()));
        require(DigestMethod.SHA256.equals(reference.getDigestMethod().getAlgorithm()));
        var transforms = reference.getTransforms();
        require(transforms.size() == 2);
        require(Transform.ENVELOPED.equals(transforms.get(0).getAlgorithm()));
        require(CanonicalizationMethod.EXCLUSIVE.equals(transforms.get(1).getAlgorithm()));
        require(value.validate(context));
    }

    private static Instant time(Element element, String field) {
        String value = element.getAttribute(field);
        require(value.endsWith("Z"));
        return Instant.parse(value);
    }

    private static Instant earlier(Instant a, Instant b) {
        return a.isBefore(b) ? a : b;
    }

    private static void checkEnvelope(Element node, String issuer, Instant now) {
        require("2.0".equals(node.getAttribute("Version")));
        require(issuer.equals(text(one(node, SAML, "Issuer"))));
        Instant issued = time(node, "IssueInstant");
        require(!issued.isBefore(now.minusSeconds(300)) && !issued.isAfter(now.plusSeconds(60)));
    }

    private static X509Certificate certificate(String encoded) throws Exception {
        byte[] der = Base64.getDecoder().decode(encoded);
        require(der.length <= 8192);
        var cert = (X509Certificate) CertificateFactory.getInstance("X.509")
            .generateCertificate(new ByteArrayInputStream(der));
        require(Arrays.equals(cert.getEncoded(), der));
        cert.checkValidity();
        require(cert.getPublicKey() instanceof RSAPublicKey rsa
            && rsa.getModulus().bitLength() >= 2048 && rsa.getModulus().bitLength() <= 8192);
        require(cert.getKeyUsage() == null || cert.getKeyUsage()[0]);
        return cert;
    }

    private static String process(String[] fields) throws Exception {
        var signer = certificate(fields[0]);
        if (fields.length == 1) return Long.toString(signer.getNotAfter().getTime());
        require(fields.length == 8);
        String issuer = fields[1], sp = fields[2], acs = fields[3], context = fields[4];
        boolean signedResponse = switch (fields[5]) {
            case "true" -> true;
            case "false" -> false;
            default -> throw new IllegalArgumentException();
        };
        String request = fields[6];
        Element response = parse(Base64.getDecoder().decode(fields[7]));
        Element assertion = one(response, SAML, "Assertion");
        Element envelope = optional(response, DS, "Signature");
        require(response.getElementsByTagNameNS(DS, "Signature").getLength() == (envelope == null ? 1 : 2));
        require(!signedResponse || envelope != null);
        if (envelope != null) verify(response, envelope, signer);
        verify(assertion, one(assertion, DS, "Signature"), signer);

        Instant now = Instant.now();
        checkEnvelope(response, issuer, now);
        checkEnvelope(assertion, issuer, now);
        require(acs.equals(response.getAttribute("Destination")));
        require(request.equals(response.getAttribute("InResponseTo")));
        Element status = one(one(response, PROTOCOL, "Status"), PROTOCOL, "StatusCode");
        require("urn:oasis:names:tc:SAML:2.0:status:Success".equals(status.getAttribute("Value")));
        require(optional(status, PROTOCOL, "StatusCode") == null);

        Element subject = one(assertion, SAML, "Subject");
        Element name = one(subject, SAML, "NameID");
        require(PERSISTENT.equals(name.getAttribute("Format")));
        require(issuer.equals(name.getAttribute("NameQualifier")));
        require(sp.equals(name.getAttribute("SPNameQualifier")));
        require(!name.hasAttribute("SPProvidedID"));
        String principal = text(name);
        require(!principal.isBlank() && principal.length() <= 256);
        Element confirmation = one(subject, SAML, "SubjectConfirmation");
        require(BEARER.equals(confirmation.getAttribute("Method")));
        Element data = one(confirmation, SAML, "SubjectConfirmationData");
        require(request.equals(data.getAttribute("InResponseTo")));
        require(acs.equals(data.getAttribute("Recipient")));
        require(!data.hasAttribute("NotBefore") && !data.hasAttribute("Address"));
        Instant bearerEnd = time(data, "NotOnOrAfter");

        Element conditions = one(assertion, SAML, "Conditions");
        Element restriction = one(conditions, SAML, "AudienceRestriction");
        for (var child = conditions.getFirstChild(); child != null; child = child.getNextSibling()) {
            if (child instanceof Element) require(child == restriction);
        }
        require(sp.equals(text(one(restriction, SAML, "Audience"))));
        Instant start = time(conditions, "NotBefore");
        Instant end = time(conditions, "NotOnOrAfter");
        require(start.isBefore(end) && !start.isAfter(now.plusSeconds(60)));
        require(!end.isAfter(start.plusSeconds(600)) && !bearerEnd.isAfter(now.plusSeconds(600)));
        Instant expires = earlier(end, bearerEnd);
        require(now.isBefore(expires));

        Element authn = one(assertion, SAML, "AuthnStatement");
        Element authnContext = one(authn, SAML, "AuthnContext");
        require(context.equals(text(one(authnContext, SAML, "AuthnContextClassRef"))));
        Instant authTime = time(authn, "AuthnInstant");
        require(!authTime.isAfter(now.plusSeconds(60)));
        Instant sessionEnd = earlier(signer.getNotAfter().toInstant(), authTime.plusSeconds(8 * 3600));
        if (authn.hasAttribute("SessionNotOnOrAfter")) {
            sessionEnd = earlier(sessionEnd, time(authn, "SessionNotOnOrAfter"));
        }
        require(now.isBefore(sessionEnd));
        return String.join("\n", Base64.getEncoder().encodeToString(principal.getBytes(StandardCharsets.UTF_8)),
            id(response), id(assertion), Long.toString(expires.toEpochMilli()), Long.toString(sessionEnd.toEpochMilli()));
    }

    public static void main(String[] args) {
        try {
            byte[] input = System.in.readNBytes(204801);
            require(input.length <= 204800);
            System.out.print(process(new String(input, StandardCharsets.UTF_8).split("\n", -1)));
        } catch (Exception ignored) {
            // Never return raw SAML, names or parser diagnostics to the caller.
            System.exit(1);
        }
    }
}
