import java.io.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.security.*;
import java.security.cert.X509Certificate;
import java.time.Instant;
import java.util.*;
import javax.xml.crypto.dsig.*;
import javax.xml.crypto.dsig.dom.DOMSignContext;
import javax.xml.crypto.dsig.spec.*;
import javax.xml.parsers.DocumentBuilderFactory;
import javax.xml.transform.*;
import javax.xml.transform.dom.DOMSource;
import javax.xml.transform.stream.StreamResult;
import org.w3c.dom.*;

// Synthetic, offline IdP used by the test harness. Never shipped in the image.
public final class FixtureIdp {
    private static final String ISSUER = "https://idp.example.test/issuer";
    private static final String SP = "https://desk.example.test/saml";
    private static final String ACS = "https://desk.example.test/api/v1/enterprise/saml/callback";
    private static final String CONTEXT = "urn:oasis:names:tc:SAML:2.0:ac:classes:PasswordProtectedTransport";

    private static void sign(Element target, PrivateKey key) throws Exception {
        var factory = XMLSignatureFactory.getInstance("DOM");
        var ref = factory.newReference("#" + target.getAttribute("ID"),
            factory.newDigestMethod(DigestMethod.SHA256, null),
            List.of(factory.newTransform(Transform.ENVELOPED, (TransformParameterSpec)null),
                factory.newTransform(CanonicalizationMethod.EXCLUSIVE, (TransformParameterSpec)null)), null, null);
        var info = factory.newSignedInfo(factory.newCanonicalizationMethod(
            CanonicalizationMethod.EXCLUSIVE, (C14NMethodParameterSpec)null),
            factory.newSignatureMethod(SignatureMethod.RSA_SHA256, null), List.of(ref));
        var context = new DOMSignContext(key, target,
            target.getElementsByTagNameNS("urn:oasis:names:tc:SAML:2.0:assertion", "Issuer")
                .item(0).getNextSibling());
        context.setDefaultNamespacePrefix("ds");
        context.setIdAttributeNS(target, null, "ID");
        factory.newXMLSignature(info, null).sign(context);
    }

    public static void main(String[] args) throws Exception {
        var store = KeyStore.getInstance("PKCS12");
        var password = "fixture-only".toCharArray();
        try (var input = Files.newInputStream(Path.of(args[0]))) { store.load(input, password); }
        var key = (PrivateKey) store.getKey("synthetic", password);
        var cert = (X509Certificate) store.getCertificate("synthetic");
        String request = args[1], mode = args[2], nonce = args[3];
        Instant now = Instant.now().minusSeconds(mode.equals("expired") ? 500 : 0);
        Instant end = now.plusSeconds(120);
        String xml = """
            <p:Response xmlns:p="urn:oasis:names:tc:SAML:2.0:protocol" xmlns:a="urn:oasis:names:tc:SAML:2.0:assertion"
            ID="_response%1$s" Version="2.0" Destination="%2$s" InResponseTo="%3$s" IssueInstant="%4$s">
              <a:Issuer>%5$s</a:Issuer>
              <p:Status><p:StatusCode Value="urn:oasis:names:tc:SAML:2.0:status:Success"/></p:Status>
              <a:Assertion ID="_assertion%1$s" Version="2.0" IssueInstant="%4$s">
                <a:Issuer>%5$s</a:Issuer>
                <a:Subject>
                  <a:NameID Format="urn:oasis:names:tc:SAML:2.0:nameid-format:persistent"
                      NameQualifier="%5$s" SPNameQualifier="%6$s">worker-73</a:NameID>
                  <a:SubjectConfirmation Method="urn:oasis:names:tc:SAML:2.0:cm:bearer">
                    <a:SubjectConfirmationData InResponseTo="%3$s" Recipient="%2$s" NotOnOrAfter="%7$s"/>
                  </a:SubjectConfirmation>
                </a:Subject>
                <a:Conditions NotBefore="%4$s" NotOnOrAfter="%7$s">
                  <a:AudienceRestriction><a:Audience>%8$s</a:Audience></a:AudienceRestriction>
                </a:Conditions>
                <a:AuthnStatement AuthnInstant="%4$s" SessionNotOnOrAfter="%9$s">
                  <a:AuthnContext><a:AuthnContextClassRef>%10$s</a:AuthnContextClassRef></a:AuthnContext>
                </a:AuthnStatement>
              </a:Assertion>
            </p:Response>""".formatted(nonce, ACS, request, now, ISSUER, SP, end,
                mode.equals("audience") ? "https://other.example.test" : SP, now.plusSeconds(1800), CONTEXT);
        var doc = DocumentBuilderFactory.newDefaultNSInstance().newDocumentBuilder()
            .parse(new ByteArrayInputStream(xml.getBytes(StandardCharsets.UTF_8)));
        var assertion = (Element)doc.getElementsByTagNameNS("urn:oasis:names:tc:SAML:2.0:assertion", "Assertion").item(0);
        var name = (Element)assertion.getElementsByTagNameNS("urn:oasis:names:tc:SAML:2.0:assertion", "NameID").item(0);
        switch (mode) {
            case "transient" -> name.setAttribute("Format", "urn:oasis:names:tc:SAML:2.0:nameid-format:transient");
            case "email" -> name.setAttribute("Format", "urn:oasis:names:tc:SAML:1.1:nameid-format:emailAddress");
            case "alias" -> name.setAttribute("SPProvidedID", "alias-73");
        }
        if (!mode.equals("unsigned")) sign(assertion, key);
        if (!mode.equals("assertion-only")) sign(doc.getDocumentElement(), key);
        var output = new ByteArrayOutputStream();
        TransformerFactory.newDefaultInstance().newTransformer().transform(new DOMSource(doc), new StreamResult(output));
        var encoder = Base64.getEncoder();
        System.out.println(encoder.encodeToString(cert.getEncoded()));
        System.out.print(encoder.encodeToString(output.toByteArray()));
    }
}
